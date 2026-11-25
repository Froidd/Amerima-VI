//! End-to-end tests of synthetic GFX10 VALU shaders lowered to DXIL, validated
//! by `dxil.dll` when present, and executed on the host GPU and WARP.
//!
//! Covers RDNA2 hardware semantics that differ from naive DXIL lowering:
//! `v_med3_f32`/`v_med3_f16` with NaN operands, `v_fract_f32`/`v_fract_f16`
//! near `1.0`, turn-range reduction for `v_sin_*`/`v_cos_*`, and the LDS
//! float atomics `ds_min_f32`/`ds_max_f32`.

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// SOP1 `s_mov_b32 sdst, src0`.
const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
    0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
}

/// SOP2 `op sdst, src0, src1`.
const fn sop2(op: u8, sdst: u8, src0: u8, src1: u8) -> u32 {
    0x8000_0000
        | (op as u32 & 0x7F) << 23
        | (sdst as u32 & 0x7F) << 16
        | (src1 as u32) << 8
        | src0 as u32
}

/// SMEM `s_load_dwordx4 s[dst:dst+3], s[base:base+1], 0` (soffset = null).
const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
    [
        0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1),
        125 << 25,
    ]
}

/// VOP1 `op vdst, src0` (`src0`: 0..105 = SGPR, 256..511 = VGPR).
const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
    0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
}

/// VOP3 `op vdst, src0, src1, src2` (no modifiers).
const fn vop3(op: u16, vdst: u8, src0: u16, src1: u16, src2: u16) -> [u32; 2] {
    vop3_mod(op, vdst, src0, src1, src2, 0, 0, 0, false)
}

/// VOP3 `op vdst, src0, src1, src2` with explicit `abs`, `neg`, `omod`, `clamp`.
#[allow(clippy::too_many_arguments)]
const fn vop3_mod(
    op: u16,
    vdst: u8,
    src0: u16,
    src1: u16,
    src2: u16,
    abs: u8,
    neg: u8,
    omod: u8,
    clamp: bool,
) -> [u32; 2] {
    [
        0x35 << 26
            | (op as u32 & 0x3FF) << 16
            | (clamp as u32) << 15
            | (abs as u32 & 7) << 8
            | vdst as u32,
        (neg as u32 & 7) << 29
            | (omod as u32 & 3) << 27
            | (src0 as u32 & 0x1FF)
            | (src1 as u32 & 0x1FF) << 9
            | (src2 as u32 & 0x1FF) << 18,
    ]
}

/// MUBUF `buffer_store_dword vdata, off, s[srsrc:srsrc+3], 0 offset:byte_off`.
const fn buffer_store_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
    [
        0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
        0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
    ]
}

const fn sgpr(n: u8) -> u16 {
    n as u16
}

const fn vgpr(n: u8) -> u16 {
    256 + n as u16
}

/// Builds and lowers a 1-thread synthetic RDNA2 compute shader that receives
/// 4 dwords of root constants in `s0..s3`, runs `body` (leaving its result in
/// `v0`), and stores `v0` to dword 0 of the raw UAV at heap index 0.
fn build_valu_cs(body: &[u32]) -> HostShader {
    build_cs(body, 1, 0)
}

/// [`build_valu_cs`] with `threads` threads in x (thread index in `v0`
/// on entry, before `body`) and `lds_bytes` of LDS (a multiple of 512).
fn build_cs(body: &[u32], threads: u32, lds_bytes: u32) -> HostShader {
    let mut words = Vec::new();
    // s[4:5] = descriptor table address (heap index 0 -> byte offset 0).
    words.push(s_mov_b32(5, 0x80)); // inline constant 0
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    // Copy root constants s0..s3 into v1..v4 so VALU instructions operate on
    // VGPRs just as they do in real shaders.
    for i in 0..4u8 {
        words.push(vop1(0x001, i + 1, sgpr(i))); // v_mov_b32
    }
    words.extend_from_slice(body);
    words.extend_from_slice(&buffer_store_dword(0, 8, 0));
    words.push(S_ENDPGM);

    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo {
            rsrc2: (5 << 1) | ((lds_bytes / 512) << 15), // 5 user SGPRs: s0..s4
            threads: [threads, 1, 1],
        }),
        code,
    };

    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res =
        resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let lowered = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .expect("lower");

    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: res.root_indexed_views,
        approximate: false,
    };

    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        let ours = copy[4..20].to_vec();
        v.validate(&mut copy).expect("DXIL validation failed");
        assert_eq!(copy[4..20], ours[..], "container hash mismatch");
    }

    shader
}

/// One GPU test at a time. With these tests on the hardware adapter and WARP
/// from several test threads at once, now and then none of their dispatches
/// ever completes and the test binary hangs; and two GPU tests at once on
/// WARP can end the test process with an access violation. Other GPU test
/// modules take this lock too.
pub(super) static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Runs `shader` on every available SM 6.6 host (hardware GPU and WARP) for
/// each 4-dword input set and invokes `check(backend, case_index, inputs, result_dword)`.
fn run_cases(
    shader: &HostShader,
    cases: &[[u32; 4]],
    check: impl FnMut(&str, usize, [u32; 4], u32),
) {
    run_cases_on(shader, cases, &[("hardware", false), ("warp", true)], check);
}

fn run_cases_on(
    shader: &HostShader,
    cases: &[[u32; 4]],
    devices: &[(&str, bool)],
    mut check: impl FnMut(&str, usize, [u32; 4], u32),
) {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for &(label, warp) in devices {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {label} device; skipped");
            continue;
        };
        let (root, pso) = host
            .compute_pipeline(shader)
            .unwrap_or_else(|e| panic!("{label}: compute_pipeline failed: {e}"));
        for (i, &inputs) in cases.iter().enumerate() {
            let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
            for u in &shader.user_data {
                ud[u.index as usize] = match (u.root, u.slot) {
                    (RootType::Constants, 0) => inputs[u.dword as usize],
                    (RootType::Table, 1) => 0,
                    other => panic!("unexpected user data {other:?}"),
                };
            }
            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![(0, Root::Constants(ud))],
                        views: &[View::RawUav(1)],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap_or_else(|e| panic!("{label}: dispatch failed: {e}"));
            check(label, i, inputs, out[0][0]);
        }
        ran += 1;
    }
    if ran == 0 && devices.iter().all(|&(_, warp)| !warp) {
        // A case for the hardware adapter alone, on a machine without one.
        eprintln!("no SM 6.6 hardware device; a hardware-only case not run");
        return;
    }
    assert!(ran > 0, "no SM 6.6 device available ({devices:?})");
}

fn is_f16_nan(bits: u16) -> bool {
    (bits & 0x7FFF) > 0x7C00
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exp = (bits >> 10) & 0x1F;
    let mant = bits & 0x3FF;
    let f32_bits = match exp {
        0 => {
            if mant == 0 {
                sign
            } else {
                let mut m = u32::from(mant);
                let mut e = 127 - 14;
                while (m & 0x400) == 0 {
                    m <<= 1;
                    e -= 1;
                }
                sign | (e << 23) | ((m & 0x3FF) << 13)
            }
        }
        0x1F => sign | (0xFF << 23) | (u32::from(mant) << 13),
        _ => sign | ((u32::from(exp) + 112) << 23) | (u32::from(mant) << 13),
    };
    f32::from_bits(f32_bits)
}

/// `s_pack_ll_b32_b16`, `_lh_` and `_hh_` against RDNA2's definitions: D = {S1's half,
/// S0's half}, low (`l`) or high (`h`) halves as named, S0's in bits 0-15 (they were
/// refused; after fxceless/victory-fork#799).
#[test]
fn s_pack_b32_b16_packs_the_halves_it_names() {
    let cases = [[0x1234_5678u32, 0x9ABC_DEF0, 0, 0], [0xFFFF_0001, 0x0002_FFFF, 0, 0]];
    for (name, op, want) in [
        ("s_pack_ll_b32_b16", 0x32u8, (|a: u32, b: u32| b << 16 | a & 0xFFFF) as fn(u32, u32) -> u32),
        ("s_pack_lh_b32_b16", 0x33, |a, b| b & 0xFFFF_0000 | a & 0xFFFF),
        ("s_pack_hh_b32_b16", 0x34, |a, b| b & 0xFFFF_0000 | a >> 16),
    ] {
        // s12 = op(s0, s1); v0 = s12
        let shader = build_valu_cs(&[sop2(op, 12, 0, 1), vop1(0x001, 0, sgpr(12))]);
        run_cases(&shader, &cases, |backend, _, inp, got| {
            let w = want(inp[0], inp[1]);
            assert_eq!(got, w, "{backend}: {name}({:#x}, {:#x}) = {got:#x}, want {w:#x}", inp[0], inp[1]);
        });
    }
}

#[test]
fn packed_add_selects_halves_of_inline_constants() {
    // Add the inline constant 1/(2*pi) to v1 (zero) to read back its two halves.
    // The same GFX10 source field (248) has a different bit pattern for a
    // packed floating-point and a packed integer instruction.
    let cases = [
        // v_pk_add_f16 v0, 0x3118, v1
        ([0xcc0f4000, 0x1a0202f8], 0x0000_3118),
        // v_pk_add_f16 v0, 0x3118, v1 op_sel_hi:[0,1] (use low twice)
        ([0xcc0f4000, 0x120202f8], 0x3118_3118),
        // v_pk_add_u16 v0, 0x3e22f983, v1
        ([0xcc0a4000, 0x1a0202f8], 0x3e22_f983),
    ];
    for (words, expected) in cases {
        let shader = build_valu_cs(&words);
        run_cases(&shader, &[[0; 4]], |backend, _, _, got| {
            assert_eq!(got, expected, "{backend}: {words:08x?}");
        });
    }
}

#[test]
fn v_med3_f32_matches_rdna2_with_nan() {
    // v_med3_f32 v0, v1, v2, v3 (VOP3 opcode 0x157)
    let shader = build_valu_cs(&vop3(0x157, 0, vgpr(1), vgpr(2), vgpr(3)));
    let nan = f32::NAN.to_bits();
    let f = f32::to_bits;

    let cases: &[([u32; 4], Option<f32>)] = &[
        // Normal medians (all orderings).
        ([f(1.0), f(2.0), f(3.0), 0], Some(2.0)),
        ([f(3.0), f(1.0), f(2.0), 0], Some(2.0)),
        ([f(-5.0), f(0.0), f(5.0), 0], Some(0.0)),
        ([f(1.0), f(1.0), f(2.0), 0], Some(1.0)),
        // One NaN: RDNA2 returns min3 of the non-NaN operands.
        ([f(1.0), f(2.0), nan, 0], Some(1.0)),
        ([nan, f(1.0), f(0.0), 0], Some(0.0)),
        ([nan, f(0.0), f(1.0), 0], Some(0.0)),
        ([f(2.0), nan, f(1.0), 0], Some(1.0)),
        ([f(-3.0), nan, f(4.0), 0], Some(-3.0)),
        // Two NaNs: returns the sole non-NaN operand.
        ([nan, f(5.0), nan, 0], Some(5.0)),
        ([nan, nan, f(-2.0), 0], Some(-2.0)),
        ([f(7.0), nan, nan, 0], Some(7.0)),
        // Three NaNs: returns NaN.
        ([nan, nan, nan, 0], None),
    ];

    let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
    run_cases(&shader, &inputs, |backend, i, inp, got| {
        let expect = cases[i].1;
        let got_f = f32::from_bits(got);
        match expect {
            Some(want) => assert_eq!(
                got_f,
                want,
                "{backend}: v_med3_f32({:?}, {:?}, {:?}) = {got_f} ({got:#010x}), want {want}",
                f32::from_bits(inp[0]),
                f32::from_bits(inp[1]),
                f32::from_bits(inp[2]),
            ),
            None => assert!(
                got_f.is_nan(),
                "{backend}: v_med3_f32(NaN, NaN, NaN) = {got_f} ({got:#010x}), want NaN",
            ),
        }
    });
}

/// RDNA2 orders -0 below +0 in its maximums and minimums; DXIL's FMax and
/// FMin compare and select, which can give either zero.
#[test]
fn max_and_min_order_negative_zero_below_positive_zero() {
    let (pz, nz) = (0_u32, 0x8000_0000_u32);
    // Each case has a -0 and a +0 among its first two operands.
    let cases = [
        [nz, pz, nz, 0],
        [pz, nz, nz, 0],
        [nz, pz, pz, 0],
        [pz, nz, pz, 0],
    ];
    let ops = [
        ("v_max_f32", 0x110, pz),
        ("v_min_f32", 0x10F, nz),
        ("v_max3_f32", 0x154, pz),
        ("v_min3_f32", 0x151, nz),
    ];
    for (name, op, want) in ops {
        let shader = build_valu_cs(&vop3(op, 0, vgpr(1), vgpr(2), vgpr(3)));
        run_cases(&shader, &cases, |backend, _, inp, got| {
            assert_eq!(got, want, "{backend}: {name} {inp:x?}");
        });
    }

    // f16: -0 = 0x8000, +0 = 0x0000. Low 16 bits hold the f16 result.
    let (pz16, nz16) = (0x0000_u32, 0x8000_u32);
    let cases16 = [
        [nz16, pz16, nz16, 0],
        [pz16, nz16, nz16, 0],
        [nz16, pz16, pz16, 0],
        [pz16, nz16, pz16, 0],
    ];
    let ops16 = [
        ("v_max_f16", 0x139, pz16),
        ("v_min_f16", 0x13A, nz16),
        ("v_max3_f16", 0x354, pz16),
        ("v_min3_f16", 0x351, nz16),
    ];
    for (name, op, want) in ops16 {
        let shader = build_valu_cs(&vop3(op, 0, vgpr(1), vgpr(2), vgpr(3)));
        run_cases(&shader, &cases16, |backend, _, inp, got| {
            assert_eq!(got & 0xFFFF, want, "{backend}: {name} {inp:x?}");
        });
    }
}

#[test]
fn v_med3_f16_matches_rdna2_with_nan() {
    // v_med3_f16 v0, v1, v2, v3 (VOP3 opcode 0x357)
    let shader = build_valu_cs(&vop3(0x357, 0, vgpr(1), vgpr(2), vgpr(3)));
    let h0 = 0x0000u32; // 0.0
    let h1 = 0x3C00u32; // 1.0
    let h2 = 0x4000u32; // 2.0
    let h3 = 0x4200u32; // 3.0
    let h5 = 0x4500u32; // 5.0
    let hn2 = 0xC000u32; // -2.0
    let nan = 0x7E00u32;

    let cases: &[([u32; 4], Option<u16>)] = &[
        ([h1, h2, h3, 0], Some(h2 as u16)),
        ([hn2, h0, h3, 0], Some(h0 as u16)),
        ([h1, h2, nan, 0], Some(h1 as u16)),
        ([nan, h1, h0, 0], Some(h0 as u16)),
        ([nan, h0, h1, 0], Some(h0 as u16)),
        ([h2, nan, h1, 0], Some(h1 as u16)),
        ([nan, h5, nan, 0], Some(h5 as u16)),
        ([nan, nan, nan, 0], None),
    ];

    let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
    run_cases(&shader, &inputs, |backend, i, inp, got| {
        let expect = cases[i].1;
        let got_h = got as u16;
        match expect {
            Some(want) => assert_eq!(
                got_h, want,
                "{backend}: v_med3_f16({:#06x}, {:#06x}, {:#06x}) = {got_h:#06x}, want {want:#06x}",
                inp[0], inp[1], inp[2],
            ),
            None => assert!(
                is_f16_nan(got_h),
                "{backend}: v_med3_f16(NaN, NaN, NaN) = {got_h:#06x}, want NaN",
            ),
        }
    });
}

/// `v_cmp_lg_*` is "less or greater": ordered and not equal, so false when
/// either operand is a NaN (RDNA2 ISA; the same on gfx1036 hardware).
#[test]
fn v_cmp_lg_is_false_for_nan() {
    // v_cmp_lg_{f32,f16}_e64 s20, v1, v2 (VOPC 0x005 / 0x0cd in VOP3);
    // v_cndmask_b32_e64 v0, 0, 1, s20 (VOP3 0x101)
    let nan = f32::NAN.to_bits();
    let (inf, ninf) = (f32::INFINITY.to_bits(), f32::NEG_INFINITY.to_bits());
    let f = f32::to_bits;
    let f32_cases: &[([u32; 4], u32)] = &[
        ([f(1.0), f(2.0), 0, 0], 1),
        ([f(2.0), f(1.0), 0, 0], 1),
        ([f(1.0), f(1.0), 0, 0], 0),
        ([f(0.0), f(-0.0), 0, 0], 0),
        ([inf, ninf, 0, 0], 1),
        ([inf, inf, 0, 0], 0),
        ([nan, f(1.0), 0, 0], 0),
        ([f(1.0), nan, 0, 0], 0),
        ([nan, nan, 0, 0], 0),
        ([0x7F80_0001, f(0.0), 0, 0], 0), // a signalling NaN
    ];
    let f16_cases: &[([u32; 4], u32)] = &[
        ([0x3C00, 0x4000, 0, 0], 1),
        ([0x4000, 0x3C00, 0, 0], 1),
        ([0x3C00, 0x3C00, 0, 0], 0),
        ([0x0000, 0x8000, 0, 0], 0),
        ([0x7C00, 0xFC00, 0, 0], 1),
        ([0x7E00, 0x3C00, 0, 0], 0),
        ([0x3C00, 0x7E00, 0, 0], 0),
        ([0x7E00, 0x7E00, 0, 0], 0),
        ([0x7C01, 0x0000, 0, 0], 0),           // a signalling NaN
        ([0xABCD_3C00, 0x1234_7E00, 0, 0], 0), // only the low halves are read
    ];
    for (op, what, cases) in [
        (0x005u16, "v_cmp_lg_f32", f32_cases),
        (0x0cd, "v_cmp_lg_f16", f16_cases),
    ] {
        let mut body = vop3(op, 20, vgpr(1), vgpr(2), 0x80).to_vec();
        body.extend_from_slice(&vop3(0x101, 0, 0x80, 0x81, sgpr(20)));
        let shader = build_valu_cs(&body);
        let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
        run_cases(&shader, &inputs, |backend, i, inp, got| {
            let want = cases[i].1;
            assert_eq!(
                got, want,
                "{backend}: {what}({:#010x}, {:#010x}) = {got}, want {want}",
                inp[0], inp[1],
            );
        });
    }
}

#[test]
fn v_fract_f32_never_returns_one() {
    // v_fract_f32 v0, v1 (VOP1 opcode 0x020)
    let shader = build_valu_cs(&[vop1(0x020, 0, vgpr(1))]);
    let f = f32::to_bits;
    let below_one = 0x3F7F_FFFFu32;

    let cases: &[(u32, Option<u32>)] = &[
        // Tiny negatives: must clamp strictly below 1.0 (not 0x3f800000).
        (f(-1e-10), Some(below_one)),
        (f(-1e-8), Some(below_one)),
        (f(-2.0f32.powi(-25)), Some(below_one)),
        (f(-2.0f32.powi(-24)), Some(below_one)),
        // Normal values.
        (f(0.0), Some(f(0.0))),
        (f(-0.0), Some(f(0.0))),
        (f(0.25), Some(f(0.25))),
        (f(3.75), Some(f(0.75))),
        (f(-0.25), Some(f(0.75))),
        (f(-3.25), Some(f(0.75))),
        (f(1.0), Some(f(0.0))),
        (f(-1.0), Some(f(0.0))),
        // Non-finite inputs yield NaN.
        (f(f32::NAN), None),
        (f(f32::INFINITY), None),
        (f(f32::NEG_INFINITY), None),
    ];

    let inputs: Vec<[u32; 4]> = cases.iter().map(|&(x, _)| [x, 0, 0, 0]).collect();
    run_cases(&shader, &inputs, |backend, i, inp, got| {
        let expect = cases[i].1;
        match expect {
            Some(want) => assert_eq!(
                got,
                want,
                "{backend}: v_fract_f32({:?} / {:#010x}) = {got:#010x} ({:?}), want {want:#010x}",
                f32::from_bits(inp[0]),
                inp[0],
                f32::from_bits(got),
            ),
            None => assert!(
                f32::from_bits(got).is_nan(),
                "{backend}: v_fract_f32({:?}) = {got:#010x}, want NaN",
                f32::from_bits(inp[0]),
            ),
        }
    });
}

#[test]
fn v_fract_f16_never_returns_one() {
    // v_fract_f16 v0, v1 (VOP1 opcode 0x05f)
    let shader = build_valu_cs(&[vop1(0x05f, 0, vgpr(1))]);
    let below_one = 0x3BFFu16; // 1.0 - 2^-11

    assert_eq!(f16_to_f32(0x9400), -2.0f32.powi(-10));
    assert_eq!(f16_to_f32(0x9000), -2.0f32.powi(-11));
    assert_eq!(f16_to_f32(0x8C00), -2.0f32.powi(-12));

    let cases: &[(u16, Option<u16>)] = &[
        // Negatives in (-2^-11, 0): must clamp to 0x3BFF, never 0x3C00 (1.0).
        (0x8C00, Some(below_one)), // -2^-12
        (0x8400, Some(below_one)), // -2^-14
        (0x8001, Some(below_one)), // -2^-24 (smallest negative f16 subnormal)
        (0x9000, Some(below_one)), // -2^-11 (exact 1 - 2^-11 = 0x3BFF)
        (0x9400, Some(0x3BFE)),    // -2^-10 (exact 1 - 2^-10 = 0x3BFE)
        // Normal values.
        (0x0000, Some(0x0000)), // 0.0 -> 0.0
        (0x3400, Some(0x3400)), // 0.25 -> 0.25
        (0xB400, Some(0x3A00)), // -0.25 -> 0.75
        (0x4300, Some(0x3800)), // 3.5 -> 0.5
        (0x3C00, Some(0x0000)), // 1.0 -> 0.0
        // Non-finite inputs yield NaN.
        (0x7E00, None), // NaN
        (0x7C00, None), // +inf
        (0xFC00, None), // -inf
    ];

    let inputs: Vec<[u32; 4]> = cases
        .iter()
        .map(|&(x, _)| [u32::from(x), 0, 0, 0])
        .collect();
    run_cases(&shader, &inputs, |backend, i, inp, got| {
        let expect = cases[i].1;
        let got_h = got as u16;
        match expect {
            Some(want) => assert_eq!(
                got_h, want,
                "{backend}: v_fract_f16({:#06x}) = {got_h:#06x}, want {want:#06x}",
                inp[0],
            ),
            None => assert!(
                is_f16_nan(got_h),
                "{backend}: v_fract_f16({:#06x}) = {got_h:#06x}, want NaN",
                inp[0],
            ),
        }
    });
}

/// An f32 result: exactly these bits, any NaN, or within the 1 ULP the
/// RDNA2 ISA gives the transcendental ops (same sign, finite).
#[derive(Clone, Copy, Debug)]
enum F32Want {
    Bits(u32),
    Nan,
    Ulp1(f32),
}

impl F32Want {
    fn holds(self, got: u32) -> bool {
        match self {
            Self::Bits(b) => got == b,
            Self::Nan => f32::from_bits(got).is_nan(),
            Self::Ulp1(v) => {
                let v = v.to_bits();
                f32::from_bits(got).is_finite() && (got ^ v) >> 31 == 0 && got.abs_diff(v) <= 1
            }
        }
    }
}

#[test]
fn rcp_rsq_sqrt_log_exp_f32_special_values_match_rdna2() {
    use F32Want::{Bits, Nan, Ulp1};
    let f = f32::to_bits;
    let (pinf, ninf, nz, nan) = (0x7F80_0000, 0xFF80_0000, 0x8000_0000, 0x7FC0_0000);
    let rcp: &[(u32, F32Want)] = &[
        (0, Bits(pinf)),
        (nz, Bits(ninf)),
        (pinf, Bits(0)),
        (ninf, Bits(nz)),
        (nan, Nan),
        (f(2.0), Ulp1(0.5)),
        (f(-4.0), Ulp1(-0.25)),
        (f(3.0), Ulp1(1.0 / 3.0)),
        (f(1e-30), Ulp1((1.0 / f64::from(1e-30f32)) as f32)),
    ];
    // (VOP1 opcode, name, cases); v_log_f32 is log2, v_exp_f32 is 2^x.
    type Cases<'a> = &'a [(u32, F32Want)];
    let ops: &[(u16, &str, Cases)] = &[
        (0x02a, "v_rcp_f32", rcp),
        (0x02b, "v_rcp_iflag_f32", rcp),
        (
            0x02e,
            "v_rsq_f32",
            &[
                (0, Bits(pinf)),
                (nz, Bits(ninf)),
                (pinf, Bits(0)),
                (ninf, Nan),
                (f(-1.0), Nan),
                (nan, Nan),
                (f(4.0), Ulp1(0.5)),
                (f(0.25), Ulp1(2.0)),
                (f(2.0), Ulp1(std::f32::consts::FRAC_1_SQRT_2)),
            ],
        ),
        (
            0x033,
            "v_sqrt_f32",
            &[
                (0, Bits(0)),
                (nz, Bits(nz)),
                (pinf, Bits(pinf)),
                (ninf, Nan),
                (f(-1.0), Nan),
                (f(-1e-30), Nan),
                (nan, Nan),
                (f(4.0), Ulp1(2.0)),
                (f(2.0), Ulp1(std::f32::consts::SQRT_2)),
                (f(1e30), Ulp1(f64::from(1e30f32).sqrt() as f32)),
            ],
        ),
        (
            0x027,
            "v_log_f32",
            &[
                (0, Bits(ninf)),
                (nz, Bits(ninf)),
                (pinf, Bits(pinf)),
                (ninf, Nan),
                (f(-1.0), Nan),
                (nan, Nan),
                (f(1.0), Ulp1(0.0)),
                (f(8.0), Ulp1(3.0)),
                (f(0.125), Ulp1(-3.0)),
                (f(3.0), Ulp1(3f64.log2() as f32)),
            ],
        ),
        (
            0x025,
            "v_exp_f32",
            &[
                (ninf, Bits(0)),
                (pinf, Bits(pinf)),
                (nan, Nan),
                (0, Ulp1(1.0)),
                (nz, Ulp1(1.0)),
                (f(3.0), Ulp1(8.0)),
                (f(-3.0), Ulp1(0.125)),
                (f(0.5), Ulp1(std::f32::consts::SQRT_2)),
                (f(128.0), Bits(pinf)),
                (f(-200.0), Bits(0)),
            ],
        ),
    ];
    for &(op, name, cases) in ops {
        let shader = build_valu_cs(&[vop1(op, 0, vgpr(1))]);
        let inputs: Vec<[u32; 4]> = cases.iter().map(|&(x, _)| [x, 0, 0, 0]).collect();
        run_cases(&shader, &inputs, |backend, i, inp, got| {
            let want = cases[i].1;
            assert!(
                want.holds(got),
                "{backend}: {name}({:#010x} = {:?}) = {got:#010x} ({:?}), want {want:?}",
                inp[0],
                f32::from_bits(inp[0]),
                f32::from_bits(got),
            );
        });
    }
}

/// RDNA2's flt16_to_snorm16 / flt16_to_unorm16: clamp, scale by 32767 or
/// 65535, round the exact product to nearest even; NaN gives 0.
fn cvt_norm16_reference(bits: u16, signed: bool) -> u16 {
    let x = f16_to_f32(bits);
    if x.is_nan() {
        return 0;
    }
    let (lo, scale) = if signed {
        (-1.0, 32767.0)
    } else {
        (0.0, 65535.0)
    };
    // f64 holds the product of an f16 and a 16-bit scale exactly.
    let p = f64::from(x.clamp(lo, 1.0)) * scale;
    p.round_ties_even() as i32 as u16
}

#[test]
fn v_cvt_norm_i16_and_u16_f16_round_the_exact_product() {
    // Every 251st f16 pattern, plus the values where an f32 product would
    // round before the rounding to an integer, ties, and the edges.
    let mut bits: Vec<u16> = (0..=u16::MAX).step_by(251).collect();
    bits.extend([
        0x0000, 0x8000, 0x0001, 0x8001, 0x03FF, 0x0400, 0x3800, 0xB800, 0x3801, 0xB801, 0x37FF,
        0x3BFF, 0xBBFF, 0x3C00, 0xBC00, 0x3C01, 0x7BFF, 0x7C00, 0xFC00, 0x7E00, 0xFE00, 0x7C01,
        0x3A9B, 0xBA9B, 0x2E66, 0x1400,
    ]);
    for (op, signed, what) in [
        (0x063u16, true, "v_cvt_norm_i16_f16"),
        (0x064, false, "v_cvt_norm_u16_f16"),
    ] {
        // v_cvt_norm_*16_f16 v0, v1 (VOP1); v0's high half starts at 0.
        let shader = build_valu_cs(&[vop1(0x001, 0, 128), vop1(op, 0, vgpr(1))]);
        let inputs: Vec<[u32; 4]> = bits.iter().map(|&b| [u32::from(b), 0, 0, 0]).collect();
        run_cases(&shader, &inputs, |backend, i, _, got| {
            let want = cvt_norm16_reference(bits[i], signed);
            assert_eq!(
                got,
                u32::from(want),
                "{backend}: {what}({:#06x}) = {got:#010x}, want {want:#06x}",
                bits[i],
            );
        });
    }
}

#[test]
fn v_sin_and_v_cos_f32_reduce_large_turns() {
    let sin_shader = build_valu_cs(&[vop1(0x035, 0, vgpr(1))]);
    let cos_shader = build_valu_cs(&[vop1(0x036, 0, vgpr(1))]);
    let f = f32::to_bits;
    let half_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;

    let sin_cases: &[(f32, Option<f32>)] = &[
        (0.0, Some(0.0)),
        (0.25, Some(1.0)),
        (255.0, Some(0.0)),
        (255.25, Some(1.0)),
        (255.5, Some(0.0)),
        (-255.25, Some(-1.0)),
        (10_000.125, Some(half_sqrt2)),
        (f32::NAN, None),
        (f32::INFINITY, None),
        (f32::NEG_INFINITY, None),
    ];
    let sin_inputs: Vec<[u32; 4]> = sin_cases.iter().map(|&(x, _)| [f(x), 0, 0, 0]).collect();
    run_cases(&sin_shader, &sin_inputs, |backend, i, inp, got| {
        let expect = sin_cases[i].1;
        let got_f = f32::from_bits(got);
        match expect {
            Some(want) => assert!(
                (got_f - want).abs() < 1e-5,
                "{backend}: v_sin_f32({}) = {got_f}, want {want} (err = {})",
                f32::from_bits(inp[0]),
                (got_f - want).abs(),
            ),
            None => assert!(
                got_f.is_nan(),
                "{backend}: v_sin_f32({}) = {got_f}, want NaN",
                f32::from_bits(inp[0]),
            ),
        }
    });

    let cos_cases: &[(f32, Option<f32>)] = &[
        (0.0, Some(1.0)),
        (0.25, Some(0.0)),
        (255.0, Some(1.0)),
        (255.25, Some(0.0)),
        (255.5, Some(-1.0)),
        (-255.5, Some(-1.0)),
        (10_000.125, Some(half_sqrt2)),
        (f32::NAN, None),
        (f32::INFINITY, None),
        (f32::NEG_INFINITY, None),
    ];
    let cos_inputs: Vec<[u32; 4]> = cos_cases.iter().map(|&(x, _)| [f(x), 0, 0, 0]).collect();
    run_cases(&cos_shader, &cos_inputs, |backend, i, inp, got| {
        let expect = cos_cases[i].1;
        let got_f = f32::from_bits(got);
        match expect {
            Some(want) => assert!(
                (got_f - want).abs() < 1e-5,
                "{backend}: v_cos_f32({}) = {got_f}, want {want} (err = {})",
                f32::from_bits(inp[0]),
                (got_f - want).abs(),
            ),
            None => assert!(
                got_f.is_nan(),
                "{backend}: v_cos_f32({}) = {got_f}, want NaN",
                f32::from_bits(inp[0]),
            ),
        }
    });

    // Main's `trig_turns` preserves sin(-0.0) = -0.0 and produces exact +0.0 at
    // half-turns (sin) and quarter-turns (cos).
    let exact_sin: &[(u32, u32)] = &[
        (0x8000_0000, 0x8000_0000), // sin(-0.0) = -0.0
        (f(255.0), 0),              // sin(255.0) = +0.0
        (f(255.5), 0),              // sin(255.5) = +0.0
    ];
    let exact_sin_in: Vec<[u32; 4]> = exact_sin.iter().map(|&(x, _)| [x, 0, 0, 0]).collect();
    run_cases(&sin_shader, &exact_sin_in, |backend, i, inp, got| {
        let want = exact_sin[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_sin_f32({:#010x}) = {got:#010x}, want {want:#010x}",
            inp[0],
        );
    });
    let exact_cos: &[(u32, u32)] = &[
        (f(0.25), 0),   // cos(0.25) = +0.0
        (f(255.25), 0), // cos(255.25) = +0.0
    ];
    let exact_cos_in: Vec<[u32; 4]> = exact_cos.iter().map(|&(x, _)| [x, 0, 0, 0]).collect();
    run_cases(&cos_shader, &exact_cos_in, |backend, i, inp, got| {
        let want = exact_cos[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_cos_f32({:#010x}) = {got:#010x}, want {want:#010x}",
            inp[0],
        );
    });
}

#[test]
fn v_cvt_u16_and_i16_f16_saturate() {
    // v_mov_b32 v0, 0; v_cvt_u16_f16 / v_cvt_i16_f16 v0, v1 (VOP1 0x052 / 0x053).
    let cases: &[(u16, u16, u16)] = &[
        // (f16 input, u16 result, i16 result)
        (0x0000, 0, 0),          // 0
        (0x8000, 0, 0),          // -0
        (0x3E00, 1, 1),          // 1.5 -> 1 (toward zero)
        (0xBE00, 0, 0xFFFF),     // -1.5 -> 0 / -1
        (0x57D0, 125, 125),      // 125.0
        (0x7800, 32768, 32767),  // 32768 saturates i16
        (0x77FF, 32752, 32752),  // 32752, the largest f16 below 32768
        (0xF800, 0, 0x8000),     // -32768 fits i16
        (0xF801, 0, 0x8000),     // -32800 saturates i16
        (0x7BFF, 65504, 32767),  // max finite f16
        (0xFBFF, 0, 0x8000),     // -65504
        (0x7C00, 0xFFFF, 32767), // +inf
        (0xFC00, 0, 0x8000),     // -inf
        (0x7E00, 0, 0),          // NaN
        (0xFE00, 0, 0),          // -NaN
        (0x0001, 0, 0),          // smallest subnormal
    ];
    for (op, what, pick) in [
        (0x052u16, "v_cvt_u16_f16", 0usize),
        (0x053, "v_cvt_i16_f16", 1),
    ] {
        let shader = build_valu_cs(&[vop1(0x001, 0, 128), vop1(op, 0, vgpr(1))]);
        let inputs: Vec<[u32; 4]> = cases.iter().map(|c| [u32::from(c.0), 0, 0, 0]).collect();
        run_cases(&shader, &inputs, |backend, i, _, got| {
            let want = if pick == 0 { cases[i].1 } else { cases[i].2 };
            assert_eq!(
                got,
                u32::from(want),
                "{backend}: {what}({:#06x}) = {got:#010x}, want {want:#06x}",
                cases[i].0,
            );
        });
    }
}

#[test]
fn v_cvt_i32_and_u32_f32_truncate_saturate_and_take_nan_as_zero() {
    // RDNA2: toward zero, out-of-range values (infinities too) saturate, NaN
    // gives 0 – what Rust's `as` does.
    let f = f32::to_bits;
    let inputs = [
        0,
        0x8000_0000, // -0
        f(1.5),
        f(-1.5),
        f(-0.75),
        f(0.999_999_94),
        f(16_777_215.0),
        f(2_147_483_520.0), // largest f32 below 2^31
        f(2_147_483_648.0), // 2^31
        f(-2_147_483_648.0),
        f(-2_147_483_904.0), // next f32 below -2^31
        f(4_294_967_040.0),  // largest f32 below 2^32
        f(4_294_967_296.0),  // 2^32
        f(1e30),
        f(-1e30),
        0x7F80_0000, // +inf
        0xFF80_0000, // -inf
        0x7FC0_0000, // NaN
        0xFFC0_0000, // -NaN
        0x7F80_0001, // signalling NaN
        0x0000_0001, // smallest denormal
    ];
    let cases: Vec<[u32; 4]> = inputs.iter().map(|&x| [x, 0, 0, 0]).collect();
    for (op, name) in [(0x008, "v_cvt_i32_f32"), (0x007, "v_cvt_u32_f32")] {
        let shader = build_valu_cs(&[vop1(op, 0, vgpr(1))]);
        run_cases(&shader, &cases, |backend, _, inp, got| {
            let x = f32::from_bits(inp[0]);
            let want = if op == 0x008 {
                x as i32 as u32
            } else {
                x as u32
            };
            assert_eq!(
                got, want,
                "{backend}: {name}({:#010x} = {x:?}) = {got:#010x}, want {want:#010x}",
                inp[0],
            );
        });
    }
}

#[test]
fn v_cvt_f32_i32_u32_and_ubyte_round_to_nearest_even() {
    // Integers past 2^24 round to nearest even (the MODE default), as Rust's
    // `as` does; the ubyte forms convert one byte of the source.
    let inputs = [
        0,
        1,
        0xFF,
        0x0100_0001, // 2^24 + 1: tie, rounds down to even
        0x0100_0003, // 2^24 + 3: tie, rounds up to even
        0x0100_0005,
        0x7FFF_FFBF, // just below the halfway point to 2^31
        0x7FFF_FFC0, // halfway, rounds to 2^31
        0x7FFF_FFFF,
        0x8000_0000,
        0x8000_0001,
        0xFFFF_FF7F,
        0xFFFF_FF80, // u32: halfway, rounds to 2^32
        0xFFFF_FFFF,
        0x80FF_7F01,
        0x12AB_00FE,
    ];
    let ops = [
        (0x005, "v_cvt_f32_i32"),
        (0x006, "v_cvt_f32_u32"),
        (0x011, "v_cvt_f32_ubyte0"),
        (0x012, "v_cvt_f32_ubyte1"),
        (0x013, "v_cvt_f32_ubyte2"),
        (0x014, "v_cvt_f32_ubyte3"),
    ];
    let cases: Vec<[u32; 4]> = inputs.iter().map(|&x| [x, 0, 0, 0]).collect();
    for (op, name) in ops {
        let shader = build_valu_cs(&[vop1(op, 0, vgpr(1))]);
        run_cases(&shader, &cases, |backend, _, inp, got| {
            let x = inp[0];
            let want = match op {
                0x005 => x as i32 as f32,
                0x006 => x as f32,
                _ => f32::from((x >> (8 * (op - 0x011))) as u8),
            }
            .to_bits();
            // WARP's uitofp is not correctly rounded above 2^31 (it gave
            // 2^32 for 0xffffff7f); the hardware result must be exact.
            if backend == "warp" && op == 0x006 && x >= 1 << 31 && got != want {
                assert!(
                    got.abs_diff(want) <= 1,
                    "warp: {name}({x:#010x}) = {got:#010x}"
                );
                eprintln!("warp: {name}({x:#010x}) = {got:#010x}, RDNA2 gives {want:#010x}");
                return;
            }
            assert_eq!(
                got,
                want,
                "{backend}: {name}({:#010x}) = {got:#010x} ({:?}), want {want:#010x} ({:?})",
                inp[0],
                f32::from_bits(got),
                f32::from_bits(want),
            );
        });
    }
}

#[test]
fn v_sin_and_v_cos_f16_reduce_large_turns() {
    let sin_shader = build_valu_cs(&[vop1(0x060, 0, vgpr(1))]);
    let cos_shader = build_valu_cs(&[vop1(0x061, 0, vgpr(1))]);

    // Sanity-check the f16 bit encodings of large turns.
    assert_eq!(f16_to_f32(0x5BF8), 255.0);
    assert_eq!(f16_to_f32(0x5BFA), 255.25);
    assert_eq!(f16_to_f32(0x5BFC), 255.5);
    assert_eq!(f16_to_f32(0x7BFF), 65504.0);

    let sin_cases: &[(u16, Option<f32>)] = &[
        (0x5BF8, Some(0.0)),  // 255.0
        (0x5BFA, Some(1.0)),  // 255.25
        (0x5BFC, Some(0.0)),  // 255.5
        (0xDBFA, Some(-1.0)), // -255.25
        (0x7BFF, Some(0.0)),  // 65504.0 (largest finite f16, exact integer)
        (0x7E00, None),       // NaN
        (0x7C00, None),       // +inf
        (0xFC00, None),       // -inf
    ];
    let sin_inputs: Vec<[u32; 4]> = sin_cases
        .iter()
        .map(|&(x, _)| [u32::from(x), 0, 0, 0])
        .collect();
    run_cases(&sin_shader, &sin_inputs, |backend, i, inp, got| {
        let expect = sin_cases[i].1;
        let got_h = got as u16;
        match expect {
            Some(want) => {
                let got_f = f16_to_f32(got_h);
                assert!(
                    (got_f - want).abs() < 1e-3,
                    "{backend}: v_sin_f16({:#06x} = {}) = {got_f} ({got_h:#06x}), want {want}",
                    inp[0],
                    f16_to_f32(inp[0] as u16),
                );
            }
            None => assert!(
                is_f16_nan(got_h),
                "{backend}: v_sin_f16({:#06x}) = {got_h:#06x}, want NaN",
                inp[0],
            ),
        }
    });

    let cos_cases: &[(u16, Option<f32>)] = &[
        (0x5BF8, Some(1.0)),  // 255.0
        (0x5BFA, Some(0.0)),  // 255.25
        (0x5BFC, Some(-1.0)), // 255.5
        (0x7BFF, Some(1.0)),  // 65504.0 (largest finite f16, exact integer)
        (0x7E00, None),       // NaN
        (0x7C00, None),       // +inf
        (0xFC00, None),       // -inf
    ];
    let cos_inputs: Vec<[u32; 4]> = cos_cases
        .iter()
        .map(|&(x, _)| [u32::from(x), 0, 0, 0])
        .collect();
    run_cases(&cos_shader, &cos_inputs, |backend, i, inp, got| {
        let expect = cos_cases[i].1;
        let got_h = got as u16;
        match expect {
            Some(want) => {
                let got_f = f16_to_f32(got_h);
                assert!(
                    (got_f - want).abs() < 1e-3,
                    "{backend}: v_cos_f16({:#06x} = {}) = {got_f} ({got_h:#06x}), want {want}",
                    inp[0],
                    f16_to_f32(inp[0] as u16),
                );
            }
            None => assert!(
                is_f16_nan(got_h),
                "{backend}: v_cos_f16({:#06x}) = {got_h:#06x}, want NaN",
                inp[0],
            ),
        }
    });
}

#[test]
fn bfe_signed_and_unsigned_match_rdna2() {
    // v_bfe_i32 v0, v1, v2, v3 (VOP3 opcode 0x149)
    let v_signed = build_valu_cs(&vop3(0x149, 0, vgpr(1), vgpr(2), vgpr(3)));
    // v_bfe_u32 v0, v1, v2, v3 (VOP3 opcode 0x148)
    let v_unsigned = build_valu_cs(&vop3(0x148, 0, vgpr(1), vgpr(2), vgpr(3)));
    // s_bfe_i32 s6, s0, s1 (SOP2 opcode 0x28: s1 = off[4:0] | width[22:16]); v_mov_b32 v0, s6
    let s_signed = build_valu_cs(&[sop2(0x28, 6, 0, 1), vop1(0x001, 0, sgpr(6))]);
    // s_bfe_u32 s6, s0, s1 (SOP2 opcode 0x27); v_mov_b32 v0, s6
    let s_unsigned = build_valu_cs(&[sop2(0x27, 6, 0, 1), vop1(0x001, 0, sgpr(6))]);

    let signed_cases: &[([u32; 4], u32)] = &[
        // Field crosses bit 31: extends from bit 31.
        ([0xd2f9_0159, 28, 16, 0], 0xffff_fffd),
        ([0x8000_0000, 31, 4, 0], 0xffff_ffff),
        ([0x7000_0000, 28, 8, 0], 0x0000_0007),
        // Normal fields inside 32 bits.
        ([0x0000_0080, 4, 4, 0], 0xffff_fff8),
        ([0x0000_0070, 4, 4, 0], 0x0000_0007),
        // Edge widths: 0 yields 0; v_bfe masks width to 5 bits (32 -> 0),
        // while 31 extracts all remaining bits from offset 4.
        ([0xffff_ffff, 4, 0, 0], 0),
        ([0x8000_0000, 4, 31, 0], 0xf800_0000),
    ];
    let v_in: Vec<[u32; 4]> = signed_cases.iter().map(|c| c.0).collect();
    run_cases(&v_signed, &v_in, |backend, i, inp, got| {
        let want = signed_cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_bfe_i32({:#010x}, {}, {}) = {got:#010x}, want {want:#010x}",
            inp[0], inp[1], inp[2],
        );
    });
    // v_bfe_i32 width is 5-bit (src2[4:0]), so width=32 wraps to 0.
    run_cases(
        &v_signed,
        &[[0x8000_0000, 4, 32, 0]],
        |backend, _, _, got| {
            assert_eq!(got, 0, "{backend}: v_bfe_i32 width 32 should mask to 0");
        },
    );

    // s_bfe_i32 width is 7-bit (src1[22:16]), so width=32 keeps all 32 bits.
    let mut s_cases = signed_cases.to_vec();
    s_cases.push(([0x8000_0000, 4, 32, 0], 0xf800_0000));
    let s_in: Vec<[u32; 4]> = s_cases
        .iter()
        .map(|&(inp, _)| [inp[0], (inp[1] & 31) | ((inp[2] & 0x7F) << 16), 0, 0])
        .collect();
    run_cases(&s_signed, &s_in, |backend, i, inp, got| {
        let want = s_cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: s_bfe_i32({:#010x}, {:#010x}) = {got:#010x}, want {want:#010x}",
            inp[0], inp[1],
        );
    });

    let unsigned_cases: &[([u32; 4], u32)] = &[
        ([0xd2f9_0159, 28, 16, 0], 0x0000_000d),
        ([0x8000_0000, 31, 4, 0], 0x0000_0001),
        ([0xffff_ffff, 4, 0, 0], 0),
        ([0x8000_0000, 4, 31, 0], 0x0800_0000),
    ];
    let u_in: Vec<[u32; 4]> = unsigned_cases.iter().map(|c| c.0).collect();
    run_cases(&v_unsigned, &u_in, |backend, i, inp, got| {
        let want = unsigned_cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_bfe_u32({:#010x}, {}, {}) = {got:#010x}, want {want:#010x}",
            inp[0], inp[1], inp[2],
        );
    });

    // s_bfe_u32 width is 7-bit (src1[22:16]), so width=32 keeps all remaining bits without sign extension.
    let mut su_cases = unsigned_cases.to_vec();
    su_cases.push(([0x8000_0000, 4, 32, 0], 0x0800_0000));
    let su_in: Vec<[u32; 4]> = su_cases
        .iter()
        .map(|&(inp, _)| [inp[0], (inp[1] & 31) | ((inp[2] & 0x7F) << 16), 0, 0])
        .collect();
    run_cases(&s_unsigned, &su_in, |backend, i, inp, got| {
        let want = su_cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: s_bfe_u32({:#010x}, {:#010x}) = {got:#010x}, want {want:#010x}",
            inp[0], inp[1],
        );
    });
}

#[test]
fn f16_omod_applies_before_clamp() {
    // VOP3 v_add_f16 (0x132 = 0x100 + VOP2 0x32): v0 = (v1 + v2) * omod [clamp]
    let mul2 = build_valu_cs(&vop3_mod(0x132, 0, vgpr(1), vgpr(2), 0, 0, 0, 1, false));
    let mul4 = build_valu_cs(&vop3_mod(0x132, 0, vgpr(1), vgpr(2), 0, 0, 0, 2, false));
    let div2 = build_valu_cs(&vop3_mod(0x132, 0, vgpr(1), vgpr(2), 0, 0, 0, 3, false));
    let div2_clamp = build_valu_cs(&vop3_mod(0x132, 0, vgpr(1), vgpr(2), 0, 0, 0, 3, true));

    // f16 constants: 0.25=0x3400, 0.5=0x3800, 0.75=0x3A00, 1.0=0x3C00, 1.5=0x3E00, 2.0=0x4000, -0.5=0xB800
    run_cases(
        &mul2,
        &[[0x3400, 0x3800, 0, 0]], // (0.25 + 0.5) * 2 = 1.5 (0x3E00)
        |backend, _, _, got| {
            assert_eq!(got as u16, 0x3E00, "{backend}: v_add_f16 mul:2");
        },
    );
    run_cases(
        &mul4,
        &[[0x3400, 0x3400, 0, 0]], // (0.25 + 0.25) * 4 = 2.0 (0x4000)
        |backend, _, _, got| {
            assert_eq!(got as u16, 0x4000, "{backend}: v_add_f16 mul:4");
        },
    );
    run_cases(
        &div2,
        &[[0x3E00, 0x3E00, 0, 0]], // (1.5 + 1.5) / 2 = 1.5 (0x3E00)
        |backend, _, _, got| {
            assert_eq!(got as u16, 0x3E00, "{backend}: v_add_f16 div:2");
        },
    );
    // Ordering check: (0.75 + 0.75) = 1.5; div:2 before clamp gives 0.75 (0x3A00),
    // whereas clamp before div:2 would give 0.5 (0x3800).
    let clamp_cases: &[(u16, u16, u16)] = &[
        (0x3A00, 0x3A00, 0x3A00), // (0.75 + 0.75) / 2 = 0.75 -> 0.75
        (0x3E00, 0x3E00, 0x3C00), // (1.5 + 1.5) / 2 = 1.5 -> clamped to 1.0
        (0xB800, 0xB800, 0x0000), // (-0.5 + -0.5) / 2 = -0.5 -> clamped to 0.0
    ];
    let inputs: Vec<[u32; 4]> = clamp_cases
        .iter()
        .map(|&(a, b, _)| [u32::from(a), u32::from(b), 0, 0])
        .collect();
    run_cases(&div2_clamp, &inputs, |backend, i, _, got| {
        let want = clamp_cases[i].2;
        assert_eq!(
            got as u16, want,
            "{backend}: v_add_f16 div:2 clamp case {i}: got {:#06x}, want {want:#06x}",
            got as u16,
        );
    });
}

#[test]
fn cvt_16bit_int_from_f16_saturates_and_honors_modifiers() {
    // VOP3 v_cvt_u16_f16 = 0x1D2 (0x180 + VOP1 0x52)
    // VOP3 v_cvt_i16_f16 = 0x1D3 (0x180 + VOP1 0x53)
    let cvt_u16 = build_valu_cs(&vop3_mod(0x1D2, 0, vgpr(1), 0, 0, 0, 0, 0, false));
    let cvt_u16_abs = build_valu_cs(&vop3_mod(0x1D2, 0, vgpr(1), 0, 0, 1, 0, 0, false));
    let cvt_i16 = build_valu_cs(&vop3_mod(0x1D3, 0, vgpr(1), 0, 0, 0, 0, 0, false));
    let cvt_i16_neg = build_valu_cs(&vop3_mod(0x1D3, 0, vgpr(1), 0, 0, 0, 1, 0, false));

    let u16_cases: &[(u16, u16)] = &[
        (0xBC00, 0),      // -1.0 -> 0
        (0xFC00, 0),      // -inf -> 0
        (0x7E00, 0),      // +qNaN -> 0
        (0xFE00, 0),      // -qNaN -> 0
        (0x7C01, 0),      // +sNaN -> 0
        (0x57BC, 123),    // 123.75 -> 123
        (0x7BFF, 65504),  // 65504.0 (max finite f16) -> 65504
        (0x7C00, 0xFFFF), // +inf -> 65535 (saturated)
    ];
    let u16_in: Vec<[u32; 4]> = u16_cases.iter().map(|&(x, _)| [u32::from(x), 0, 0, 0]).collect();
    run_cases(&cvt_u16, &u16_in, |backend, i, inp, got| {
        let want = u16_cases[i].1;
        assert_eq!(
            got as u16, want,
            "{backend}: v_cvt_u16_f16({:#06x}) = {:#06x}, want {want:#06x}",
            inp[0], got as u16,
        );
    });
    run_cases(
        &cvt_u16_abs,
        &[[0xD7BC, 0, 0, 0]], // |-123.75| -> 123
        |backend, _, _, got| {
            assert_eq!(got as u16, 123, "{backend}: v_cvt_u16_f16 |src0|");
        },
    );

    let i16_cases: &[(u16, u16)] = &[
        (0xFC00, 0x8000),           // -inf -> -32768
        (0xF8E2, 0x8000),           // -40000.0 -> -32768 (saturated, not wrapped)
        (0xD7BC, (-123i16) as u16), // -123.75 -> -123
        (0x7E00, 0),                // +qNaN -> 0
        (0xFE00, 0),                // -qNaN -> 0
        (0x7C01, 0),                // +sNaN -> 0
        (0x57BC, 123),              // 123.75 -> 123
        (0x78E2, 0x7FFF),           // +40000.0 -> 32767 (saturated, not wrapped)
        (0x7C00, 0x7FFF),           // +inf -> 32767
    ];
    let i16_in: Vec<[u32; 4]> = i16_cases.iter().map(|&(x, _)| [u32::from(x), 0, 0, 0]).collect();
    run_cases(&cvt_i16, &i16_in, |backend, i, inp, got| {
        let want = i16_cases[i].1;
        assert_eq!(
            got as u16, want,
            "{backend}: v_cvt_i16_f16({:#06x}) = {:#06x}, want {want:#06x}",
            inp[0], got as u16,
        );
    });
    run_cases(
        &cvt_i16_neg,
        &[[0x57BC, 0, 0, 0], [0x78E2, 0, 0, 0]], // -(123.75) -> -123; -(40000.0) -> -32768
        |backend, i, _, got| {
            let want = [(-123i16) as u16, 0x8000][i];
            assert_eq!(got as u16, want, "{backend}: v_cvt_i16_f16 -src0 case {i}");
        },
    );
}

const S_BARRIER: u32 = 0xBF8A_0000;

/// VOP2 `op vdst, src0, vsrc1`.
const fn vop2(op: u8, vdst: u8, src0: u16, vsrc1: u8) -> u32 {
    (op as u32 & 0x3F) << 25 | (vdst as u32) << 17 | (vsrc1 as u32) << 9 | (src0 as u32 & 0x1FF)
}

/// DS `op vdst, addr, data0` at offset 0.
const fn ds(op: u8, vdst: u8, addr: u8, data0: u8) -> [u32; 2] {
    [
        0x36 << 26 | (op as u32) << 18,
        (vdst as u32) << 24 | (data0 as u32) << 8 | addr as u32,
    ]
}

const DS_WRITE_B32: u8 = 0x0D;
const DS_MIN_F32: u8 = 0x12;
const DS_MAX_F32: u8 = 0x13;
const DS_MIN_RTN_F32: u8 = 0x32;
const DS_MAX_RTN_F32: u8 = 0x33;
const DS_READ_B32: u8 = 0x36;

/// What RDNA2 writes for `ds_max_f32` / `ds_min_f32` over a dword holding
/// `old` with `data` (bits), as measured on gfx1036 with f32 denormals kept:
/// an sNaN, data first, then memory, is written quieted; otherwise a NaN
/// loses to a number (two quiet NaNs give the data); numbers compare as
/// floats with -0 below +0.
fn lds_min_max_ref(old: u32, data: u32, max: bool) -> u32 {
    let nan = |x: u32| x & 0x7FFF_FFFF > 0x7F80_0000;
    let snan = |x: u32| nan(x) && x & 0x40_0000 == 0;
    let key = |x: u32| {
        let b = x as i32;
        if b < 0 { b ^ 0x7FFF_FFFF } else { b }
    };
    if snan(data) {
        return data | 0x40_0000;
    }
    if snan(old) {
        return old | 0x40_0000;
    }
    match (nan(data), nan(old)) {
        (true, true) | (false, true) => return data,
        (true, false) => return old,
        (false, false) => {}
    }
    let take = if max {
        key(data) > key(old)
    } else {
        key(data) < key(old)
    };
    if take { data } else { old }
}

#[test]
fn ds_min_max_f32_order_floats_and_return_the_old_value() {
    let values = [
        0.0f32,
        -0.0,
        1.0,
        -1.0,
        2.5,
        -2.5,
        1e-30,
        -1e-30,
        f32::from_bits(1), // denormal
        f32::from_bits(0x8000_0001),
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        f32::MIN,
    ];
    // Quiet and signalling NaNs of both signs, in memory and as data.
    let nans = [
        0x7FC0_0000u32,
        0xFFC0_0000,
        0x7F80_0001,
        0xFFA0_0000,
        0x7FBF_FFFF,
    ];
    let bits: Vec<u32> = values.iter().map(|v| v.to_bits()).chain(nans).collect();
    let mut cases: Vec<[u32; 4]> = Vec::new();
    for &old in &bits {
        for &data in &bits {
            cases.push([old, data, 0, 0]);
        }
    }
    for (rtn, plain, max, what) in [
        (DS_MAX_RTN_F32, DS_MAX_F32, true, "ds_max"),
        (DS_MIN_RTN_F32, DS_MIN_F32, false, "ds_min"),
    ] {
        // v5 = 0; LDS[v5] = v1; the atomic with v2; v0 = the old value
        // (rtn) or the dword afterwards (read back).
        let mut returns_old = vec![vop1(0x001, 5, 0x80)];
        returns_old.extend(ds(DS_WRITE_B32, 0, 5, 1));
        returns_old.extend(ds(rtn, 0, 5, 2));
        let mut returns_new = vec![vop1(0x001, 5, 0x80)];
        returns_new.extend(ds(DS_WRITE_B32, 0, 5, 1));
        returns_new.extend(ds(plain, 0, 5, 2));
        returns_new.extend(ds(DS_READ_B32, 0, 5, 0));
        for (body, old_result) in [(returns_old, true), (returns_new, false)] {
            // One thread with LDS declares WaveSize(32), which WARP's
            // pipeline creation refuses: hardware only (the 64-thread test
            // below runs on WARP too).
            let shader = build_cs(&body, 1, 512);
            run_cases_on(
                &shader,
                &cases,
                &[("hardware", false)],
                |backend, _, inp, got| {
                    let (old, data) = (f32::from_bits(inp[0]), f32::from_bits(inp[1]));
                    let want = if old_result {
                        inp[0]
                    } else {
                        lds_min_max_ref(inp[0], inp[1], max)
                    };
                    assert_eq!(
                        got,
                        want,
                        "{backend}: {what}_f32 on {old:e} [{:#010x}] with {data:e} [{:#010x}] gave {got:#010x}, want {want:#010x} ({})",
                        inp[0],
                        inp[1],
                        if old_result {
                            "old value"
                        } else {
                            "dword after"
                        },
                    );
                },
            );
        }
    }
}

/// DS `op vdst, addr, data0, data1` at offset 0.
const fn ds2(op: u8, vdst: u8, addr: u8, data0: u8, data1: u8) -> [u32; 2] {
    let [w0, w1] = ds(op, vdst, addr, data0);
    [w0, w1 | (data1 as u32) << 16]
}

/// The 32-bit LDS atomics the translator lowers, against their RDNA2
/// definitions: the dword they leave (the form without a result, read back)
/// and the one they return (the `_rtn` form, opcode 0x20 above: the dword
/// from before) for an initial dword and two operands. `ds_sub_u32` was an
/// atomicrmw sub, which DXIL has not (fxceless/victory-fork#638), and NVIDIA's
/// driver refuses the pipeline for that and for an add of the negation.
#[test]
fn lds_integer_atomics_leave_and_return_what_rdna2_does() {
    type Op = fn(u32, u32, u32) -> u32;
    let ops: [(&str, u8, Op); 11] = [
        ("ds_add_u32", 0x00, |m, a, _| m.wrapping_add(a)),
        ("ds_sub_u32", 0x01, |m, a, _| m.wrapping_sub(a)),
        ("ds_min_i32", 0x05, |m, a, _| (m as i32).min(a as i32) as u32),
        ("ds_max_i32", 0x06, |m, a, _| (m as i32).max(a as i32) as u32),
        ("ds_min_u32", 0x07, |m, a, _| m.min(a)),
        ("ds_max_u32", 0x08, |m, a, _| m.max(a)),
        ("ds_and_b32", 0x09, |m, a, _| m & a),
        ("ds_or_b32", 0x0A, |m, a, _| m | a),
        ("ds_xor_b32", 0x0B, |m, a, _| m ^ a),
        // DATA is the comparand, DATA2 the dword stored on a match.
        ("ds_cmpst_b32", 0x10, |m, a, b| if m == a { b } else { m }),
        ("ds_wrxchg_b32", 0x0D, |_, a, _| a),
    ];
    let values = [0u32, 1, 5, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF];
    let mut cases = Vec::new();
    for &m in &values {
        for &a in &values {
            for b in [0u32, 0xF0F0_F0F0] {
                cases.push([m, a, b, 0]);
            }
        }
    }
    let mut failures = Vec::new();
    for (name, op, reference) in ops {
        // ds_wrxchg_b32 has only its _rtn form (0x2D); 0x0D is ds_write_b32.
        let plain = (op != 0x0D).then_some(op);
        // v5 = 0; LDS[v5] = v1; the atomic with v2 (and v3); v0 = the old
        // dword (rtn) or the dword afterwards (read back).
        let start = |l: &mut Vec<u32>| {
            l.push(vop1(0x001, 5, 0x80));
            l.extend(ds(DS_WRITE_B32, 0, 5, 1));
        };
        let mut rtn = Vec::new();
        start(&mut rtn);
        rtn.extend(ds2(op + 0x20, 0, 5, 2, 3));
        let mut forms = vec![(rtn, true)];
        if let Some(op) = plain {
            let mut body = Vec::new();
            start(&mut body);
            body.extend(ds2(op, 0, 5, 2, 3));
            body.extend(ds(DS_READ_B32, 0, 5, 0));
            forms.push((body, false));
        }
        for (body, returns_old) in forms {
            // One thread with LDS declares WaveSize(32), which WARP refuses.
            let shader = build_cs(&body, 1, 512);
            run_cases_on(&shader, &cases, &[("hardware", false)], |backend, _, inp, got| {
                let want = if returns_old { inp[0] } else { reference(inp[0], inp[1], inp[2]) };
                if got != want && failures.len() < 40 {
                    let form = if returns_old { "returns" } else { "leaves" };
                    failures.push(format!(
                        "{backend}: {name} over {:#x} with {:#x}, {:#x} {form} {got:#x}, want {want:#x}",
                        inp[0], inp[1], inp[2]
                    ));
                }
            });
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("
"));
}

#[test]
fn ds_min_max_f32_are_atomic_across_waves() {
    // 64 threads (two host waves of 32 or one of 64): LDS[0] = v1, then
    // every thread applies (thread - 32) as a float; v0 = LDS[0].
    for (op, max, init, want) in [
        (DS_MAX_F32, true, f32::NEG_INFINITY, 31.0f32),
        (DS_MAX_F32, true, 100.0, 100.0),
        (DS_MIN_F32, false, f32::INFINITY, -32.0),
        (DS_MIN_F32, false, -0.0, -32.0),
    ] {
        let mut body = vec![vop1(0x001, 5, 0x80)];
        body.extend(ds(DS_WRITE_B32, 0, 5, 1));
        body.push(S_BARRIER);
        body.push(vop2(0x26, 6, vgpr(0), 3)); // v_sub_nc_u32 v6, v0, v3
        body.push(vop1(0x005, 6, vgpr(6))); // v_cvt_f32_i32
        body.extend(ds(op, 0, 5, 6));
        body.push(S_BARRIER);
        body.extend(ds(DS_READ_B32, 0, 5, 0));
        let shader = build_cs(&body, 64, 512);
        run_cases(
            &shader,
            &[[init.to_bits(), 0, 32, 0]],
            |backend, _, _, got| {
                assert_eq!(
                    f32::from_bits(got),
                    want,
                    "{backend}: {} from {init} over 64 threads",
                    if max { "max" } else { "min" },
                );
            },
        );
    }
}

/// `ds_write_b8` from 64 threads into one LDS dword: thread t writes byte
/// t & 3 with the value 1 << ((t >> 2) & 7), so the lanes of each byte write
/// different single bits in the same instruction. As on the console one
/// lane's value stands in each byte (a single bit); a clear and a set as two
/// atomics OR them together (0xFF). After fxceless/victory-fork#913.
#[test]
fn ds_write_b8_leaves_one_lanes_byte_where_lanes_write_the_same_byte() {
    const DS_WRITE_B8: u8 = 0x1E;
    let mut body = vec![vop1(0x001, 5, 0x80)]; // v_mov_b32 v5, 0
    body.extend(ds(DS_WRITE_B32, 0, 5, 1)); // LDS[0] = v1
    body.push(S_BARRIER);
    body.push(vop2(0x16, 6, 0x82, 0)); // v_lshrrev_b32 v6, 2, v0
    body.push(vop2(0x1B, 6, 0x87, 6)); // v_and_b32 v6, 7, v6
    body.push(vop1(0x001, 8, 0x81)); // v_mov_b32 v8, 1
    body.push(vop2(0x1A, 7, vgpr(6), 8)); // v_lshlrev_b32 v7, v6, v8
    body.push(vop2(0x1B, 9, 0x83, 0)); // v_and_b32 v9, 3, v0
    body.extend(ds(DS_WRITE_B8, 0, 9, 7)); // byte LDS[v9] = v7
    body.push(S_BARRIER);
    body.extend(ds(DS_READ_B32, 0, 5, 0));
    let shader = build_cs(&body, 64, 512);
    run_cases(&shader, &[[0xA5A5_A5A5, 0, 0, 0]], |backend, _, _, got| {
        for (b, byte) in got.to_le_bytes().into_iter().enumerate() {
            assert!(byte.is_power_of_two(), "{backend}: byte {b} of {got:#010x} is no single lane's value");
        }
    });
}

#[test]
fn v_cmp_class_f16_matches_rdna2() {
    // v_cmp_class_f16_e64 s6, v1, v2 (VOP3 opcode 0x08f); v_cndmask_b32_e64 v0, 0, 1, s6
    let cmp_lo = build_valu_cs(&[
        vop3(0x08f, 6, vgpr(1), vgpr(2), 0)[0],
        vop3(0x08f, 6, vgpr(1), vgpr(2), 0)[1],
        vop3(0x101, 0, 0x80, 0x81, sgpr(6))[0],
        vop3(0x101, 0, 0x80, 0x81, sgpr(6))[1],
    ]);
    // Same with op_sel:[1,0] (high half of v1) + neg on src0 (bit 29 of w1).
    let [mut w0, mut w1] = vop3(0x08f, 6, vgpr(1), vgpr(2), 0);
    w0 |= 1 << 11; // opsel[0] = 1 (high half)
    w1 |= 1 << 29; // neg[0] = 1
    let cmp_hi_neg = build_valu_cs(&[
        w0,
        w1,
        vop3(0x101, 0, 0x80, 0x81, sgpr(6))[0],
        vop3(0x101, 0, 0x80, 0x81, sgpr(6))[1],
    ]);

    // All 10 IEEE-754 binary16 classes: bit k corresponds to class k.
    let classes: &[(u32, u32)] = &[
        (0x7C01, 0), // sNaN (+sNaN, quiet bit 0x0200 clear)
        (0xFDFF, 0), // -sNaN (sign ignored for NaNs)
        (0x7E00, 1), // +qNaN
        (0xFE01, 1), // -qNaN
        (0xFC00, 2), // -inf
        (0xBC00, 3), // -normal (-1.0)
        (0x8001, 4), // -denormal
        (0x8000, 5), // -0.0
        (0x0000, 6), // +0.0
        (0x0001, 7), // +denormal
        (0x3C00, 8), // +normal (+1.0)
        (0x7C00, 9), // +inf
    ];
    let mut cases = Vec::new();
    for &(bits, cls) in classes {
        // Exact class bit -> true; complement of class bit across all 10 bits -> false.
        cases.push(([bits, 1u32 << cls, 0, 0], 1u32));
        cases.push(([bits, 0x3FF & !(1u32 << cls), 0, 0], 0u32));
    }
    let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
    run_cases(&cmp_lo, &inputs, |backend, i, inp, got| {
        let want = cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_cmp_class_f16({:#06x}, {:#05x}) = {got}, want {want}",
            inp[0], inp[1],
        );
    });

    // High half with neg: high half 0x3C00 (+1.0) negated -> -normal (class 3);
    // high half 0x7C01 (+sNaN) negated -> still sNaN (class 0, not quieted).
    let hi_cases: &[([u32; 4], u32)] = &[
        ([0x3C00_0000, 1 << 3, 0, 0], 1),
        ([0x3C00_0000, 1 << 8, 0, 0], 0),
        ([0x7C01_FFFF, 1 << 0, 0, 0], 1),
        ([0x7C01_FFFF, 1 << 1, 0, 0], 0),
    ];
    let hi_in: Vec<[u32; 4]> = hi_cases.iter().map(|c| c.0).collect();
    run_cases(&cmp_hi_neg, &hi_in, |backend, i, inp, got| {
        let want = hi_cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_cmp_class_f16(-hi({:#010x}), {:#05x}) = {got}, want {want}",
            inp[0], inp[1],
        );
    });
}

#[test]
fn cvt_f32_f64_matches_rdna2() {
    // v_cvt_f32_f64 v0, v[1:2] (VOP1 opcode 0x00f)
    let shader = build_valu_cs(&[vop1(0x00f, 0, vgpr(1))]);

    let cases: &[(f64, f32)] = &[
        (0.0, 0.0),
        (-0.0, -0.0),
        (1.0, 1.0),
        (-1.0, -1.0),
        (std::f64::consts::PI, std::f32::consts::PI),
        (65536.5, 65536.5),
        (1.0e-30, (1.0e-30f64) as f32),
        (1.0e38, 1.0e38),
    ];

    let inputs: Vec<[u32; 4]> = cases
        .iter()
        .map(|&(d, _)| {
            let bits = d.to_bits();
            [bits as u32, (bits >> 32) as u32, 0, 0]
        })
        .collect();

    run_cases(&shader, &inputs, |backend, i, _, got| {
        let want = cases[i].1.to_bits();
        assert_eq!(
            got,
            want,
            "{}: v_cvt_f32_f64({}) = {:#010x} ({}), want {:#010x} ({})",
            backend,
            cases[i].0,
            got,
            f32::from_bits(got),
            want,
            cases[i].1,
        );
    });
}

#[test]
fn cvt_f32_f64_decodes_double_inline_constants() {
    let values = [
        0.5,
        -0.5,
        1.0,
        -1.0,
        2.0,
        -2.0,
        4.0,
        -4.0,
        f64::from_bits(0x3fc4_5f30_6dc9_c882) as f32,
    ];
    for (code, value) in (240..=248).zip(values) {
        let shader = build_valu_cs(&[vop1(0x00f, 0, code)]);
        run_cases(&shader, &[[0; 4]], |backend, _, _, got| {
            assert_eq!(
                got,
                value.to_bits(),
                "{backend}: FP64 inline constant {code} should convert to {value}"
            );
        });
    }
    // Integer inline 1 is a bit pattern, a tiny positive double.
    let integer_one = build_valu_cs(&[vop1(0x00f, 0, 129)]);
    run_cases(&integer_one, &[[0; 4]], |backend, _, _, got| {
        assert_eq!(got, 0, "{backend}: integer inline bits");
    });
}

#[test]
fn cvt_f32_f64_uses_literal_as_the_high_word() {
    for (high, value) in [
        (0x4008_0000, 3.0f32),
        (0xc00c_0000, -3.5),
        (0x8000_0000, -0.0),
    ] {
        let shader = build_valu_cs(&[vop1(0x00f, 0, 255), high]);
        run_cases(&shader, &[[0; 4]], |backend, _, _, got| {
            assert_eq!(
                got,
                value.to_bits(),
                "{backend}: FP64 literal {high:#010x} in the high dword"
            );
        });
    }
}

#[test]
fn cvt_f32_f64_applies_e64_source_and_output_modifiers() {
    const ABS: u32 = 1 << 8;
    const NEG: u32 = 1 << 29;
    const CLAMP: u32 = 1 << 15;
    const MUL_2: u32 = 1 << 27;
    for (input, abs_clamp, neg_omod, expected) in [
        (-1.25f64, ABS, 0, 1.25f32),
        (-1.25, 0, NEG, 1.25),
        (-1.25, ABS, NEG, -1.25),
        (-0.75, ABS | CLAMP, MUL_2, 1.0),
    ] {
        let mut words = vop3(0x18f, 0, vgpr(1), 0, 0);
        words[0] |= abs_clamp;
        words[1] |= neg_omod;
        let shader = build_valu_cs(&words);
        let bits = input.to_bits();
        run_cases(
            &shader,
            &[[bits as u32, (bits >> 32) as u32, 0, 0]],
            |backend, _, _, got| {
                assert_eq!(
                    got,
                    expected.to_bits(),
                    "{backend}: {words:08x?} input {input}"
                );
            },
        );
    }
}

#[test]
fn cvt_f32_f64_rounds_to_nearest_even_and_keeps_infinities_and_nan() {
    // v_cvt_f32_f64 v0, v[1:2]
    let shader = build_valu_cs(&[vop1(0x00f, 0, vgpr(1))]);
    let f = f32::to_bits;
    let cases: &[(f64, u32)] = &[
        // halfway between two floats: to the even one, either way
        (1.0 + 2f64.powi(-24), f(1.0)),
        (1.0 + 3.0 * 2f64.powi(-24), f(1.0 + 2f32.powi(-22))),
        // just past halfway: away
        (1.0 + 2f64.powi(-24) + 2f64.powi(-40), f(1.0 + 2f32.powi(-23))),
        (-(1.0 + 2f64.powi(-24) + 2f64.powi(-40)), f(-(1.0 + 2f32.powi(-23)))),
        // the largest float, a double that rounds down to it, and ones that overflow (the
        // one halfway to the next power of two rounds to even: up, past the largest)
        (f64::from(f32::MAX), f(f32::MAX)),
        (f64::from(f32::MAX) + 2f64.powi(102), f(f32::MAX)),
        (f64::from(f32::MAX) + 2f64.powi(103), f(f32::INFINITY)),
        (f64::MAX, f(f32::INFINITY)),
        (-f64::MAX, f(f32::NEG_INFINITY)),
        (f64::INFINITY, f(f32::INFINITY)),
        (f64::NEG_INFINITY, f(f32::NEG_INFINITY)),
        // the smallest normal float; doubles far below any float keep their sign
        (f64::from(f32::MIN_POSITIVE), f(f32::MIN_POSITIVE)),
        (f64::from_bits(1), 0),
        (-f64::from_bits(1), f(-0.0)),
    ];
    let mut inputs: Vec<[u32; 4]> = cases
        .iter()
        .map(|&(d, _)| {
            let bits = d.to_bits();
            [bits as u32, (bits >> 32) as u32, 0, 0]
        })
        .collect();
    // a quiet and a signalling NaN
    inputs.push([0, 0x7FF8_0000, 0, 0]);
    inputs.push([1, 0x7FF0_0000, 0, 0]);
    run_cases(&shader, &inputs, |backend, i, input, got| match cases.get(i) {
        Some(&(d, want)) => assert_eq!(
            got,
            want,
            "{backend}: v_cvt_f32_f64({d:e}) = {:e}, want {:e}",
            f32::from_bits(got),
            f32::from_bits(want)
        ),
        None => assert!(
            f32::from_bits(got).is_nan(),
            "{backend}: NaN {input:08x?} gave {got:#x}"
        ),
    });
}

#[test]
fn scalar_lshl_add_and_minmax_set_scc() {
    // SOP2 opcodes: s_addc_u32 = 0x04, s_cselect_b32 = 0x0a,
    // s_lshl{1,2,3,4}_add_u32 = 0x2e..=0x31.
    for (shift, op) in [(1u32, 0x2Eu8), (2, 0x2F), (3, 0x30), (4, 0x31)] {
        // s6 = (s0 << shift) + s1, SCC = 32-bit unsigned carry-out;
        // s7 = s2 + 0 + SCC (64-bit address/pointer high-word carry propagation);
        // v0 = s7.
        let shader = build_valu_cs(&[
            sop2(op, 6, 0, 1),
            sop2(0x04, 7, 2, 0x80),
            vop1(0x001, 0, sgpr(7)),
        ]);
        let cases: &[([u32; 4], u32)] = &[
            // Non-zero sum, no carry -> SCC must be 0 (not `r != 0`).
            ([3, 4, 10, 0], 10),
            // Exact zero result with carry shifted out of s0 -> SCC must be 1.
            ([1u32 << (32 - shift), 0, 10, 0], 11),
            // Carry from addition wrap only (shift does not overflow).
            ([1, 0xFFFF_FFFF, 10, 0], 11),
            // Carry from shift overflow only (addition does not wrap).
            ([0x8000_0000, 5, 10, 0], 11),
            // Carry from both shift and addition.
            ([0xFFFF_FFFF, 0xFFFF_FFFF, 10, 0], 11),
            // Zero + zero -> no carry.
            ([0, 0, 10, 0], 10),
        ];
        let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
        run_cases(&shader, &inputs, |backend, i, inp, got| {
            let want = cases[i].1;
            let expected_carry = u32::from((((u64::from(inp[0]) << shift) + u64::from(inp[1])) >> 32) != 0);
            assert_eq!(want, inp[2] + expected_carry);
            assert_eq!(
                got, want,
                "{backend}: s_lshl{shift}_add_u32({:#010x}, {:#010x}) + s_addc_u32({}) = {got}, want {want}",
                inp[0], inp[1], inp[2],
            );
        });
    }

    // s_min_i32 (0x06), s_min_u32 (0x07), s_max_i32 (0x08), s_max_u32 (0x09):
    // SCC = 1 iff src0 won the comparison (`src0 < src1` or `src0 > src1`).
    let minmax_ops: &[(u8, &str, fn(u32, u32) -> bool)] = &[
        (0x06, "s_min_i32", |a, b| (a as i32) < (b as i32)),
        (0x07, "s_min_u32", |a, b| a < b),
        (0x08, "s_max_i32", |a, b| (a as i32) > (b as i32)),
        (0x09, "s_max_u32", |a, b| a > b),
    ];
    let pairs: &[(u32, u32)] = &[
        (0, 5),
        (5, 0),
        (5, 3),
        (3, 5),
        (5, 5),
        (0, 0),
        (0, (-5i32) as u32),
        ((-5i32) as u32, 0),
        ((-5i32) as u32, (-5i32) as u32),
        (0x8000_0000, 1),
        (1, 0x8000_0000),
    ];
    let inputs: Vec<[u32; 4]> = pairs.iter().map(|&(a, b)| [a, b, 0, 0]).collect();
    for &(op, name, pred_fn) in minmax_ops {
        // s6 = op(s0, s1), SCC = src0 won; s7 = SCC ? 1 : 0; v0 = s7.
        let shader = build_valu_cs(&[
            sop2(op, 6, 0, 1),
            sop2(0x0A, 7, 0x81, 0x80),
            vop1(0x001, 0, sgpr(7)),
        ]);
        run_cases(&shader, &inputs, |backend, i, inp, got| {
            let want = u32::from(pred_fn(inp[0], inp[1]));
            assert_eq!(
                got, want,
                "{backend}: {name}({:#010x}, {:#010x}) SCC = {got}, want {want} (case {i})",
                inp[0], inp[1],
            );
        });
    }
}

#[test]
fn wave_prefix_f32_uses_signed_flag_and_validates() {
    // 32-thread wave32 inclusive float prefix sum over v5 = float(v0):
    // lowers via `dx.op.wavePrefixOp.f32(val, 0 /*Sum*/, 0 /*signed*/)`.
    // Passing `unsigned = 1` on f32 is rejected by `dxil.dll`.
    let dpp16 = |src0: u8, ctrl: u16| -> u32 {
        0xF << 28 | 0xF << 24 | (ctrl as u32 & 0x1FF) << 8 | src0 as u32
    };
    let mut words = Vec::new();
    words.push(s_mov_b32(5, 0x80)); // s5 = 0
    words.extend_from_slice(&s_load_dwordx4(8, 4)); // s[8:11] = UAV
    words.push(vop1(0x006, 5, vgpr(0))); // v_cvt_f32_u32 v5, v0
    // Whole-wave inclusive f32 prefix sum of v5 into v1:
    words.push(0xBE80_0000 | 6 << 16 | 0x3D << 8 | 193); // s_or_saveexec_b32 s6, -1
    words.extend_from_slice(&vop3(0x101, 1, 0x80, vgpr(5), sgpr(6))); // v_cndmask_b32 v1, 0.0, v5, s6
    for shift in [1u16, 2, 4, 8] {
        words.push(vop2(0x03, 1, 0xFA, 1)); // v_add_f32_dpp v1, v1, v1 row_shr:shift
        words.push(dpp16(1, 0x110 + shift));
    }
    words.extend_from_slice(&vop3(0x360, 7, vgpr(1), 128 + 15, 0)); // v_readlane_b32 s7, v1, 15
    words.extend_from_slice(&[0xBEFE_03FF, 0xFFFF_0000]); // s_mov_b32 exec_lo, 0xFFFF0000
    words.push(vop2(0x03, 1, sgpr(7), 1)); // v_add_f32 v1, s7, v1
    words.push(0xBEFE_0306); // s_mov_b32 exec_lo, s6
    // Store each lane's prefix sum to UAV[v0].
    words.push(0x340E_0082); // v_lshlrev_b32 v7, 2, v0
    words.extend_from_slice(&[0xE070_1000, 0x8002_0107]); // buffer_store_dword v1, v7, s[8:11], 0 offen
    words.push(S_ENDPGM);

    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 4,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1,
            threads: [32, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, None).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let st = structure::structure(&p).unwrap();
    let l = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .unwrap();
    assert!(l.wave_ops, "expected wave prefix lowering");
    let mut dxil = l.dxil;
    #[cfg(windows)]
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut dxil).unwrap();
    }
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil,
        user_data: l.user_data,
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: l.root_cbvs,
        root_srvs: l.root_srvs,
        root_uavs: l.root_uavs,
        root_indexed_views: Vec::new(),
        approximate: false,
    };
    #[cfg(windows)]
    {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(host) = Host::new(false)
            && let Ok((root, pso)) = host.compute_pipeline(&shader)
        {
            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![(0, Root::Constants(vec![0; 5]))],
                        views: &[View::RawUav(32)],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap();
            for lane in 0..32u32 {
                let got = f32::from_bits(out[0][lane as usize]);
                let want = (lane * (lane + 1) / 2) as f32;
                assert_eq!(got, want, "lane {lane}: got {got}, want {want}");
            }
        }
    }
}

/// MIMG sampled instruction encoding (`r128 = 0`, `nsa = 0`).
#[allow(clippy::too_many_arguments)]
const fn mimg_sample(
    op: u8,
    dim: u8,
    dmask: u8,
    a16: bool,
    vdata: u8,
    vaddr: u8,
    srsrc: u8,
    ssamp: u8,
) -> [u32; 2] {
    [
        0x3C << 26
            | (op as u32 & 0x7F) << 18
            | (dmask as u32 & 0xF) << 8
            | (dim as u32 & 7) << 3
            | (op as u32 >> 7 & 1),
        (a16 as u32) << 30
            | ((ssamp as u32 >> 2) & 0x1F) << 21
            | ((srsrc as u32 >> 2) & 0x1F) << 16
            | (vdata as u32) << 8
            | vaddr as u32,
    ]
}

fn build_sampled_cs(body: &[u32], vgprs: u16) -> HostShader {
    let mut words = Vec::new();
    // s[4:5] = view table (SRV at 0, UAV at 8 dwords); s[6:7] = sampler table (offset 0).
    words.push(s_mov_b32(5, 0x80));
    words.push(s_mov_b32(7, 0x80));
    // s_load_dwordx8 s[8:15], s[4:5], 0x0
    words.extend_from_slice(&[0xF40C_0202, 0xFA00_0000]);
    // s_load_dwordx4 s[16:19], s[6:7], 0x0
    words.extend_from_slice(&s_load_dwordx4(16, 6));
    // s_load_dwordx4 s[20:23], s[4:5], 0x20
    words.extend_from_slice(&[0xF408_0502, 0xFA00_0020]);
    words.extend_from_slice(body);
    words.extend_from_slice(&buffer_store_dword(0, 20, 0));
    words.push(S_ENDPGM);

    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 6,
                slot: 2,
            },
        ],
        used: vec![
            UsedResource {
                kind: ResourceType::Srv,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 8,
                user_data: 4,
                slot: 1,
            },
            UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 8,
                lower_bound: 0,
                stride: 4,
                dwords: 4,
                user_data: 4,
                slot: 1,
            },
            UsedResource {
                kind: ResourceType::Sampler,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 6,
                slot: 2,
            },
        ],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 7 << 1,
            threads: [1, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, None).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let st = structure::structure(&p).unwrap();
    let l = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .unwrap();
    let mut dxil = l.dxil;
    #[cfg(windows)]
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut dxil).unwrap();
    }
    HostShader {
        stage: HwStage::Cs,
        dxil,
        user_data: l.user_data,
        samplers: l.samplers,
        static_samplers: Vec::new(),
        root_cbvs: l.root_cbvs,
        root_srvs: l.root_srvs,
        root_uavs: l.root_uavs,
        root_indexed_views: Vec::new(),
        approximate: false,
    }
}

#[test]
fn mimg_3d_sample_offset_preserves_z_and_a16() {
    // 4x4x4 3D texture: texel (x, y, z) stores R = z*100 + y*10 + x.
    let mut texels = Vec::with_capacity(64);
    for z in 0..4u32 {
        for y in 0..4u32 {
            for x in 0..4u32 {
                texels.push([(z * 100 + y * 10 + x) as f32, 0.0, 0.0, 1.0]);
            }
        }
    }
    // Base coordinate = texel (1, 1, 2) -> (u, v, w) = (0.375, 0.375, 0.625).
    // Exact in both f32 and f16: 0.375 = 0x3600, 0.625 = 0x3900.
    // Test offsets: (+1, +2, -1) -> (2, 3, 1) = 132; (-1, +1, +1) -> (0, 2, 3) = 320.
    let offset_cases: &[(u32, f32, &str)] = &[
        (0x003F_0201, 132.0, "(+1, +2, -1)"),
        (0x0001_013F, 320.0, "(-1, +1, +1)"),
    ];
    for &(off_word, want, label) in offset_cases {
        for a16 in [false, true] {
            let mut body = Vec::new();
            // v2 = constant 32-bit offset word (always 32-bit even under a16).
            body.extend_from_slice(&[vop1(0x001, 2, 0xFF), off_word]);
            if a16 {
                // v3 = (v=0.375_f16 << 16) | u=0.375_f16; v4 = w=0.625_f16.
                body.extend_from_slice(&[vop1(0x001, 3, 0xFF), 0x3600_3600]);
                body.extend_from_slice(&[vop1(0x001, 4, 0xFF), 0x0000_3900]);
            } else {
                body.extend_from_slice(&[vop1(0x001, 3, 0xFF), 0.375f32.to_bits()]);
                body.extend_from_slice(&[vop1(0x001, 4, 0xFF), 0.375f32.to_bits()]);
                body.extend_from_slice(&[vop1(0x001, 5, 0xFF), 0.625f32.to_bits()]);
            }
            // image_sample_lz_o (0x37), dim=2 (3D), dmask=1, v0, v[2..], s[8:15], s[16:19].
            body.extend_from_slice(&mimg_sample(0x37, 2, 1, a16, 0, 2, 8, 16));
            let shader = build_sampled_cs(&body, 8);

            #[cfg(windows)]
            {
                use windows::Win32::Graphics::Direct3D12::*;
                let sampler = [D3D12_SAMPLER_DESC {
                    Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
                    AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                    AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                    AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                    MaxAnisotropy: 1,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                }];
                let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
                for (backend, warp) in [("hardware", false), ("WARP", true)] {
                    let Ok(host) = Host::new(warp) else {
                        continue;
                    };
                    let (root, pso) = host.compute_pipeline(&shader).unwrap();
                    let out = host
                        .dispatch(
                            &root,
                            &pso,
                            &Dispatch {
                                roots: vec![(0, Root::Constants(vec![0; 7]))],
                                views: &[View::Texture3D(4, 4, 4, &texels), View::RawUav(16)],
                                samplers: &sampler,
                                groups: [1, 1, 1],
                            },
                        )
                        .unwrap();
                    let got = f32::from_bits(out[0][0]);
                    assert_eq!(
                        got, want,
                        "{backend}: 3D image_sample_lz_o a16={a16} offset {label} got {got}, want {want}",
                    );
                }
            }
        }
    }
}

#[test]
fn mimg_cube_sample_d_selects_exact_log2_mip() {
    // 8x8 mipmapped cubemap (4 mips: 8, 4, 2, 1); every texel in mip m has R = m as f32.
    let m0 = vec![[0.0f32, 0.0, 0.0, 1.0]; 6 * 8 * 8];
    let m1 = vec![[1.0f32, 0.0, 0.0, 1.0]; 6 * 4 * 4];
    let m2 = vec![[2.0f32, 0.0, 0.0, 1.0]; 6 * 2 * 2];
    let m3 = vec![[3.0f32, 0.0, 0.0, 1.0]; 6];
    let mips: [&[[f32; 4]]; 4] = [&m0, &m1, &m2, &m3];

    // image_sample_d (0x22), dim=3 (cube), dmask=1, a16=false:
    // v1=ddx_s (from s0), v2=ddx_t=0, v3=ddy_s=0, v4=ddy_t=0, v5=s=1.5, v6=t=1.5, v7=face=0.0 (+X).
    let mut body = Vec::new();
    body.push(vop1(0x001, 1, sgpr(0)));
    for r in 2..=4u8 {
        body.push(vop1(0x001, r, 0x80)); // 0.0
    }
    body.extend_from_slice(&[vop1(0x001, 5, 0xFF), 1.5f32.to_bits()]);
    body.extend_from_slice(&[vop1(0x001, 6, 0xFF), 1.5f32.to_bits()]);
    body.push(vop1(0x001, 7, 0x80)); // face 0 (+X)
    body.extend_from_slice(&mimg_sample(0x22, 3, 1, false, 0, 1, 8, 16));
    let shader = build_sampled_cs(&body, 8);

    // With trilinear filtering and mip m filled with m.0, sampleLevel returns the exact LOD.
    // Face width = 8 -> texels = g * 8 -> expected LOD = log2(g * 8).
    let cases: &[(f32, f32)] = &[
        (0.125, 0.0),          // texels = 1 -> log2(1) = 0.0
        (0.25, 1.0),           // texels = 2 -> log2(2) = 1.0 (before fix: 1.443)
        (0.353_553_4, 1.5),    // texels = 2*sqrt(2) -> log2 = 1.5 (before fix: 2.164)
        (0.5, 2.0),            // texels = 4 -> log2(4) = 2.0 (before fix: 2.885)
    ];

    #[cfg(windows)]
    {
        use windows::Win32::Graphics::Direct3D12::*;
        let sampler = [D3D12_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            MaxAnisotropy: 1,
            MaxLOD: f32::MAX,
            ..Default::default()
        }];
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        for (backend, warp) in [("hardware", false), ("WARP", true)] {
            let Ok(host) = Host::new(warp) else {
                continue;
            };
            let (root, pso) = host.compute_pipeline(&shader).unwrap();
            for &(g, want) in cases {
                let out = host
                    .dispatch(
                        &root,
                        &pso,
                        &Dispatch {
                            roots: vec![(0, Root::Constants(vec![g.to_bits(), 0, 0, 0, 0, 0, 0]))],
                            views: &[View::CubeMips(8, &mips), View::RawUav(16)],
                            samplers: &sampler,
                            groups: [1, 1, 1],
                        },
                    )
                    .unwrap();
                let got = f32::from_bits(out[0][0]);
                assert!(
                    (got - want).abs() < 0.05,
                    "{backend}: cube image_sample_d g={g} returned LOD {got}, want {want}",
                );
            }
        }
    }
}

/// MTBUF instruction encoding (`tbuffer_load_format_*`, soffset = inline 0).
const fn mtbuf(op: u8, format: u8, vdata: u8, vaddr: u8, srsrc: u8, offset: u16) -> [u32; 2] {
    [
        0x3A << 26
            | (format as u32 & 0x7F) << 19
            | (op as u32 & 0x7) << 16
            | (offset as u32 & 0xFFF),
        0x80 << 24
            | ((op as u32 >> 3) & 1) << 21
            | ((srsrc as u32 >> 2) & 0x1F) << 16
            | (vdata as u32) << 8
            | vaddr as u32,
    ]
}

#[test]
fn tbuffer_load_format_d16_packs_float_and_int_channels() {
    // MTBUF opcodes: tbuffer_load_format_d16_xyz = 0x0a, tbuffer_load_format_d16_xyzw = 0x0b.
    // Input raw SRV at table offset 0 dwords (heap index 0); output raw UAV at 8 dwords (index 1).
    let cases: &[(u8, u8, &[u32], [u32; 2], &str)] = &[
        // 16_16_16_16_FLOAT (71), xyzw: [1.0, -2.0, 0.5, 4.0]
        (
            0x0B,
            71,
            &[0xC000_3C00, 0x4400_3800],
            [0xC000_3C00, 0x4400_3800],
            "16_16_16_16_FLOAT xyzw",
        ),
        // 16_16_FLOAT (29), xyzw: missing z=0.0 (0x0000), w=1.0 (0x3C00)
        (
            0x0B,
            29,
            &[0xBC00_3800, 0],
            [0xBC00_3800, 0x3C00_0000],
            "16_16_FLOAT xyzw defaults",
        ),
        // 16_16_16_16_FLOAT (71), xyz: odd 3rd channel leaves high half of v2 zero
        (
            0x0A,
            71,
            &[0xC000_3C00, 0x4400_3800],
            [0xC000_3C00, 0x0000_3800],
            "16_16_16_16_FLOAT xyz",
        ),
        // 8_8_8_8_UINT (60), xyzw: [0x01, 0x12, 0x80, 0xFF]
        (
            0x0B,
            60,
            &[0xFF80_1201],
            [0x0012_0001, 0x00FF_0080],
            "8_8_8_8_UINT xyzw",
        ),
        // 8_8_8_8_SINT (61), xyzw: [-1, -128, 127, 0]
        (
            0x0B,
            61,
            &[0x007F_80FF],
            [0xFF80_FFFF, 0x0000_007F],
            "8_8_8_8_SINT xyzw",
        ),
        // 32_32_32_32_UINT (75), xyzw: clamps values > 0xFFFF to 0xFFFF
        (
            0x0B,
            75,
            &[0, 65535, 70000, u32::MAX],
            [0xFFFF_0000, 0xFFFF_FFFF],
            "32_32_32_32_UINT xyzw clamp",
        ),
        // 32_32_32_32_SINT (76), xyzw: clamps to [-32768, 32767]
        (
            0x0B,
            76,
            &[(-40000i32) as u32, (-1i32) as u32, 32767, 50000],
            [0xFFFF_8000, 0x7FFF_7FFF],
            "32_32_32_32_SINT xyzw clamp",
        ),
    ];

    for &(op, fmt, input, want, label) in cases {
        let mut words = Vec::new();
        words.push(s_mov_b32(5, 0x80)); // s5 = 0
        words.extend_from_slice(&s_load_dwordx4(8, 4)); // s[8:11] = SRV (offset 0)
        // s_load_dwordx4 s[12:15], s[4:5], 0x20 (UAV at table offset 8 dwords)
        words.extend_from_slice(&[0xF408_0302, 0xFA00_0020]);
        words.push(vop1(0x001, 0, 0x80)); // v0 = 0
        words.extend_from_slice(&mtbuf(op, fmt, 1, 0, 8, 0)); // load into v[1:2]
        words.extend_from_slice(&buffer_store_dword(1, 12, 0));
        words.extend_from_slice(&buffer_store_dword(2, 12, 4));
        words.push(S_ENDPGM);

        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 4,
            layout: vec![
                RootParam {
                    root: RootType::Constants,
                    table_offset_dwords: 0,
                    sgprs: 4,
                    base_register: 0,
                    user_data: 0,
                    slot: 0,
                },
                RootParam {
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 4,
                    slot: 1,
                },
            ],
            used: vec![
                UsedResource {
                    kind: ResourceType::Srv,
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    lower_bound: 0,
                    stride: 4,
                    dwords: 4,
                    user_data: 4,
                    slot: 1,
                },
                UsedResource {
                    kind: ResourceType::Uav,
                    root: RootType::Table,
                    table_offset_dwords: 8,
                    lower_bound: 0,
                    stride: 4,
                    dwords: 4,
                    user_data: 4,
                    slot: 1,
                },
            ],
            io: StageIo::Cs(ComputeIo {
                rsrc2: 5 << 1,
                threads: [1, 1, 1],
            }),
            code,
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
        let res = resource::track(&p, &native.layout, native.stage, None).unwrap();
        let io = io::raise(&p, &native).unwrap();
        let st = structure::structure(&p).unwrap();
        let l = lower::lower(&lower::Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        })
        .unwrap();
        let mut dxil = l.dxil;
        #[cfg(windows)]
        if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
            v.validate(&mut dxil).unwrap();
        }
        let shader = HostShader {
            stage: HwStage::Cs,
            dxil,
            user_data: l.user_data,
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: l.root_cbvs,
            root_srvs: l.root_srvs,
            root_uavs: l.root_uavs,
            root_indexed_views: Vec::new(),
            approximate: false,
        };
        #[cfg(windows)]
        for (backend, warp) in [("hardware", false), ("WARP", true)] {
            let Ok(host) = Host::new(warp) else {
                continue;
            };
            let (root, pso) = host.compute_pipeline(&shader).unwrap();
            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![(0, Root::Constants(vec![0, 0, 0, 0, 0]))],
                        views: &[
                            View::Buffer {
                                data: input,
                                stride: super::host::Stride::Raw,
                            },
                            View::RawUav(16),
                        ],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap();
            assert_eq!(
                [out[0][0], out[0][1]],
                want,
                "{backend}: {label}: got [{:#010x}, {:#010x}], want [{:#010x}, {:#010x}]",
                out[0][0],
                out[0][1],
                want[0],
                want[1],
            );
        }
    }
}

#[test]
fn float_compares_that_are_always_false_or_true() {
    let cmp_shader = |op: u16| {
        let cmp = vop3(op, 6, vgpr(1), vgpr(2), 0);
        let sel = vop3(0x101, 0, 0x80, 0x81, sgpr(6));
        build_valu_cs(&[cmp[0], cmp[1], sel[0], sel[1]])
    };
    let cmpx_shader = |op: u16| {
        let vopc = 0x7C00_0000 | (op as u32) << 17 | 2 << 9 | vgpr(1) as u32;
        build_valu_cs(&[
            s_mov_b32(6, 0x7E),   // s_mov_b32 s6, exec_lo
            vop1(0x001, 0, 0x80), // v_mov_b32 v0, 0
            vopc,                 // v_cmpx_* exec_lo, v1, v2
            vop1(0x001, 0, 0x81), // v_mov_b32 v0, 1 (guarded by narrowed EXEC)
            s_mov_b32(0x7E, 6),   // s_mov_b32 exec_lo, s6
        ])
    };

    let f32_inputs: &[[u32; 4]] = &[
        [0.0f32.to_bits(), 0.0f32.to_bits(), 0, 0],
        [(-0.0f32).to_bits(), 1.0f32.to_bits(), 0, 0],
        [(-2.5f32).to_bits(), 3.75f32.to_bits(), 0, 0],
        [f32::INFINITY.to_bits(), f32::NEG_INFINITY.to_bits(), 0, 0],
        [0x7FC0_0000, 1.0f32.to_bits(), 0, 0], // qNaN
        [0x7F80_0001, 0xFF80_0001, 0, 0],      // +sNaN, -sNaN
    ];
    let f16_inputs: &[[u32; 4]] = &[
        [0x0000, 0x8000, 0, 0], // +0.0, -0.0
        [0x3C00, 0xBC00, 0, 0], // +1.0, -1.0
        [0x7C00, 0xFC00, 0, 0], // +inf, -inf
        [0x7E00, 0x3C00, 0, 0], // qNaN, +1.0
        [0x7C01, 0xFC01, 0, 0], // +sNaN, -sNaN
    ];

    for (name, op, want, inputs) in [
        ("v_cmp_f_f32", 0x000, 0u32, f32_inputs),
        ("v_cmp_tru_f32", 0x00f, 1u32, f32_inputs),
        ("v_cmp_f_f16", 0x0c8, 0u32, f16_inputs),
        ("v_cmp_tru_f16", 0x0ef, 1u32, f16_inputs),
    ] {
        let cs = cmp_shader(op);
        run_cases(&cs, inputs, |backend, _, inp, got| {
            assert_eq!(
                got, want,
                "{backend}: {name}({:#010x}, {:#010x}) = {got}, want {want}",
                inp[0], inp[1],
            );
        });
    }

    for (name, op, want, inputs) in [
        ("v_cmpx_f_f32", 0x010, 0u32, f32_inputs),
        ("v_cmpx_tru_f32", 0x01f, 1u32, f32_inputs),
        ("v_cmpx_f_f16", 0x0d8, 0u32, f16_inputs),
        ("v_cmpx_tru_f16", 0x0ff, 1u32, f16_inputs),
    ] {
        let cs = cmpx_shader(op);
        run_cases(&cs, inputs, |backend, _, inp, got| {
            assert_eq!(
                got, want,
                "{backend}: {name}({:#010x}, {:#010x}) = {got}, want {want}",
                inp[0], inp[1],
            );
        });
    }
}

#[test]
fn scalar_sign_extension_preserves_scc() {
    for (opcode, byte) in [(0x19, true), (0x1a, false)] {
        let shader = build_valu_cs(&[
            0xbf06_8001,               // s_cmp_eq_u32 s1, 0
            0xbe86_0000 | opcode << 8, // sign-extend s0 into s6
            sop2(0x0a, 7, 6, 2),       // s_cselect_b32 s7, s6, s2
            vop1(0x001, 0, sgpr(7)),
        ]);
        let mut cases = Vec::new();
        for input in [
            0,
            0xffff_007f,
            0x1234_0080,
            0xaaaa_7fff,
            0x5555_8000,
            u32::MAX,
        ] {
            for flag_input in [0, 1] {
                cases.push([input, flag_input, 0x1234_5678, 0]);
            }
        }
        run_cases(
            &shader,
            &cases,
            |backend, _, [input, flag_input, fallback, _], got| {
                let extended = if byte {
                    i32::from(input as i8)
                } else {
                    i32::from(input as i16)
                };
                assert_eq!(
                    got,
                    if flag_input == 0 {
                        extended as u32
                    } else {
                        fallback
                    },
                    "{backend}"
                );
            },
        );
    }
}

#[test]
fn scalar_zero_counts_set_scc_for_nonzero_results() {
    let cases = [
        [0, 0, 0, 0],
        [u32::MAX, u32::MAX, 0, 0],
        [u32::MAX, 0, 0, 0],
        [0, u32::MAX, 0, 0],
        [0x8000_0001, 0xaaaa_5555, 0, 0],
    ];
    for (opcode, wide) in [(0x0d, false), (0x0e, true)] {
        // Count zero bits in s0 or s[0:1] into s6. Complement the count on SCC=0.
        let shader = build_valu_cs(&[
            0xbe86_0000 | opcode << 8,
            sop2(0x0a, 7, 128, 193),
            sop2(0x12, 7, 6, 7),
            vop1(0x001, 0, sgpr(7)),
        ]);
        run_cases(&shader, &cases, |backend, _, inputs, got| {
            let count = inputs[0].count_zeros() + if wide { inputs[1].count_zeros() } else { 0 };
            assert_eq!(got, if count == 0 { u32::MAX } else { count }, "{backend}");
        });
    }
}

#[test]
fn bitwise_mov_and_cndmask_preserve_subnormals_and_snans() {
    let patterns: &[u32] = &[
        0x0000_0001, // +subnormal
        0x8000_0001, // -subnormal
        0x7F80_0001, // +sNaN
        0xFF80_0042, // -sNaN
        0x0000_0000, // +0.0
        0x8000_0000, // -0.0
        (-1.5f32).to_bits(),
        3.25f32.to_bits(),
    ];

    for (abs, neg, expected) in [
        (1u8, 0u8, (|x: u32| x & 0x7FFF_FFFF) as fn(u32) -> u32),
        (0u8, 1u8, |x: u32| x ^ 0x8000_0000),
        (1u8, 1u8, |x: u32| x | 0x8000_0000),
    ] {
        let mov = build_valu_cs(&vop3_mod(0x181, 0, vgpr(1), 0, 0, abs, neg, 0, false));
        let cases: Vec<[u32; 4]> = patterns.iter().map(|&x| [x, 0, 0, 0]).collect();
        run_cases(&mov, &cases, |backend, _, inp, got| {
            let want = expected(inp[0]);
            assert_eq!(
                got, want,
                "{backend}: v_mov_b32(abs={abs}, neg={neg}, {:#010x}) = {got:#010x}, want {want:#010x}",
                inp[0],
            );
        });
    }

    // v_cmp_ne_u32_e64 s6, v3, 0; v_cndmask_b32_e64 v0, |v1|, -v2, s6
    let cmp = vop3(0x0c5, 6, vgpr(3), 0x80, 0);
    let sel = vop3_mod(0x101, 0, vgpr(1), vgpr(2), sgpr(6), 1, 2, 0, false);
    let cnd = build_valu_cs(&[cmp[0], cmp[1], sel[0], sel[1]]);
    let mut cases = Vec::new();
    for &x in patterns {
        cases.push([x, x, 0, 0]);
        cases.push([x, x, 1, 0]);
    }
    run_cases(&cnd, &cases, |backend, _, inp, got| {
        let want = if inp[2] != 0 {
            inp[1] ^ 0x8000_0000
        } else {
            inp[0] & 0x7FFF_FFFF
        };
        assert_eq!(
            got, want,
            "{backend}: v_cndmask_b32(|{:#010x}|, -{:#010x}, {}) = {got:#010x}, want {want:#010x}",
            inp[0], inp[1], inp[2],
        );
    });
}

#[test]
fn v_cvt_pkrtz_f16_f32_honors_clamp() {
    // v_cvt_pkrtz_f16_f32 v0, v1, v2 clamp
    let clamped = build_valu_cs(&vop3_mod(0x12f, 0, vgpr(1), vgpr(2), 0, 0, 0, 0, true));
    let cases: &[([u32; 4], u32)] = &[
        ([(-1.0f32).to_bits(), 2.0f32.to_bits(), 0, 0], 0x3C00_0000),
        ([0.5f32.to_bits(), 0.25f32.to_bits(), 0, 0], 0x3400_3800),
        ([0x7FC0_0000, (-0.0f32).to_bits(), 0, 0], 0x0000_0000),
        (
            [f32::INFINITY.to_bits(), f32::NEG_INFINITY.to_bits(), 0, 0],
            0x0000_3C00,
        ),
        // 1.0 - 2^-24 stays strictly below 1.0 and rounds toward zero to 0x3BFF.
        ([0x3F7F_FFFF, 1.0f32.to_bits(), 0, 0], 0x3C00_3BFF),
    ];
    let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
    run_cases(&clamped, &inputs, |backend, i, inp, got| {
        let want = cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_cvt_pkrtz_f16_f32 clamp({:#010x}, {:#010x}) = {got:#010x}, want {want:#010x}",
            inp[0], inp[1],
        );
    });

    // With source neg on both inputs: -(-2.0) -> 2.0 -> 1.0, -(0.5) -> -0.5 -> 0.0.
    let neg_clamped = build_valu_cs(&vop3_mod(0x12f, 0, vgpr(1), vgpr(2), 0, 0, 3, 0, true));
    run_cases(
        &neg_clamped,
        &[[(-2.0f32).to_bits(), 0.5f32.to_bits(), 0, 0]],
        |backend, _, _, got| {
            assert_eq!(
                got, 0x0000_3C00,
                "{backend}: v_cvt_pkrtz_f16_f32(-v1, -v2) clamp = {got:#010x}",
            );
        },
    );
}

#[test]
fn v_med3_min3_max3_integer_matches_rdna2() {
    let make = |op: u16| build_valu_cs(&vop3(op, 0, vgpr(1), vgpr(2), vgpr(3)));

    let min3_i = make(0x152); // v_min3_i32
    let min3_u = make(0x153); // v_min3_u32
    let max3_i = make(0x155); // v_max3_i32
    let max3_u = make(0x156); // v_max3_u32
    let med3_i = make(0x158); // v_med3_i32
    let med3_u = make(0x159); // v_med3_u32

    // (inputs [a, b, c, 0], min_i32, max_i32, med_i32, min_u32, max_u32, med_u32)
    let cases: &[([u32; 4], u32, u32, u32, u32, u32, u32)] = &[
        // Plain ascending order
        ([1, 2, 3, 0], 1, 3, 2, 1, 3, 2),
        // Reversed
        ([3, 2, 1, 0], 1, 3, 2, 1, 3, 2),
        // All equal
        ([7, 7, 7, 0], 7, 7, 7, 7, 7, 7),
        // Two equal (low)
        ([1, 1, 5, 0], 1, 5, 1, 1, 5, 1),
        // Two equal (high)
        ([5, 9, 9, 0], 5, 9, 9, 5, 9, 9),
        // Signed vs unsigned with negative numbers
        (
            [(-3i32) as u32, (-1i32) as u32, 2, 0],
            (-3i32) as u32,
            2,
            (-1i32) as u32,
            2,
            (-1i32) as u32,
            (-3i32) as u32,
        ),
        // Signed extremes
        (
            [0x8000_0000, 0x7FFF_FFFF, 0, 0],
            0x8000_0000,
            0x7FFF_FFFF,
            0,
            0,
            0x8000_0000,
            0x7FFF_FFFF,
        ),
    ];

    let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();

    let check = |name: &str,
                 shader: &HostShader,
                 extract: fn(&([u32; 4], u32, u32, u32, u32, u32, u32)) -> u32| {
        run_cases(shader, &inputs, |backend, i, inp, got| {
            let want = extract(&cases[i]);
            assert_eq!(
                got, want,
                "{backend}: {name}({:#010x}, {:#010x}, {:#010x}) = {got:#010x}, want {want:#010x}",
                inp[0], inp[1], inp[2]
            );
        });
    };

    check("v_min3_i32", &min3_i, |c| c.1);
    check("v_max3_i32", &max3_i, |c| c.2);
    check("v_med3_i32", &med3_i, |c| c.3);
    check("v_min3_u32", &min3_u, |c| c.4);
    check("v_max3_u32", &max3_u, |c| c.5);
    check("v_med3_u32", &med3_u, |c| c.6);
}

#[test]
fn v_cmp_class_f32_matches_rdna2() {
    // v_cmp_class_f32_e64 s6, v1, v2 (VOP3 encoding of VOPC 0x088)
    // v_cndmask_b32_e64 v0, 0, 1, s6
    let cmp = build_valu_cs(&[
        vop3(0x088, 6, vgpr(1), vgpr(2), 0)[0],
        vop3(0x088, 6, vgpr(1), vgpr(2), 0)[1],
        vop3(0x101, 0, 0x80, 0x81, sgpr(6))[0],
        vop3(0x101, 0, 0x80, 0x81, sgpr(6))[1],
    ]);

    // All 10 IEEE-754 binary32 classes: bit k corresponds to class k.
    let classes: &[(u32, u32)] = &[
        (0x7F80_0001, 0), // +sNaN (quiet bit 0x40_0000 clear)
        (0xFFBF_FFFF, 0), // -sNaN
        (0x7FC0_0000, 1), // +qNaN (quiet bit set)
        (0xFFC0_0001, 1), // -qNaN
        (0xFF80_0000, 2), // -inf
        (0xBF80_0000, 3), // -normal (-1.0)
        (0x8000_0001, 4), // -denormal
        (0x8000_0000, 5), // -0.0
        (0x0000_0000, 6), // +0.0
        (0x0000_0001, 7), // +denormal
        (0x3F80_0000, 8), // +normal (+1.0)
        (0x7F80_0000, 9), // +inf
    ];
    let mut cases = Vec::new();
    for &(bits, cls) in classes {
        cases.push(([bits, 1u32 << cls, 0, 0], 1u32));
        cases.push(([bits, 0x3FF & !(1u32 << cls), 0, 0], 0u32));
    }
    cases.push(([0x3F80_0000, 0, 0, 0], 0u32));
    cases.push(([0x3F80_0000, 0xFFFF_FC00, 0, 0], 0u32));

    let inputs: Vec<[u32; 4]> = cases.iter().map(|c| c.0).collect();
    run_cases(&cmp, &inputs, |backend, i, inp, got| {
        let want = cases[i].1;
        assert_eq!(
            got, want,
            "{backend}: v_cmp_class_f32({:#010x}, {:#05x}) = {got}, want {want}",
            inp[0], inp[1],
        );
    });
}

/// `x` as the nearest 16-bit float, ties to even (IEEE; f16 denormals kept), for the tests.
fn f16_nearest_even(x: f32) -> u16 {
    let bits = x.to_bits();
    let sign = (bits >> 16 & 0x8000) as u16;
    let a = x.abs();
    if a.is_nan() {
        return sign | 0x7e00 | (bits >> 13 & 0x1ff) as u16;
    }
    // 65520 and up round to infinity.
    if a >= 65520.0 {
        return sign | 0x7c00;
    }
    // Scaled so that one unit in the last place of the half is 1.0: halves below 2^-14
    // are denormals with a fixed unit of 2^-24.
    let e = if a < f32::from_bits(0x3880_0000) { -24 } else { (a.log2().floor() as i32) - 10 };
    let unit = 2f64.powi(e);
    let q = f64::from(a) / unit;
    let floor = q.floor();
    let rest = q - floor;
    let mut m = floor as u32;
    if rest > 0.5 || rest == 0.5 && m & 1 == 1 {
        m += 1;
    }
    // m units of 2^e: rebuild the half (a carry into the next binade is fine).
    let value = f64::from(m) * unit;
    let h = if value == 0.0 {
        0
    } else if value < 2f64.powi(-14) {
        (value / 2f64.powi(-24)) as u16
    } else {
        let exp = value.log2().floor() as i32;
        let mant = (value / 2f64.powi(exp) - 1.0) * 1024.0;
        ((exp + 15) as u16) << 10 | mant as u16
    };
    sign | h
}

/// `v_cvt_f16_f32` rounds to nearest, ties to even, whatever the host's own
/// conversion does (NVIDIA's rounds toward zero): with `VICTORY_F16_NEAREST`
/// on by default the translation gives the console's half for ties, values
/// between halves, halves' denormals, overflow and NaN.
#[test]
fn cvt_f16_f32_rounds_to_nearest_even() {
    let mut inputs: Vec<f32> = vec![
        1.0, -1.0, 0.0, -0.0, 65504.0, 65519.0, 65520.0, -65536.0, 1e9, f32::INFINITY,
        f32::NEG_INFINITY, 6.1035156e-5, 5.9604645e-8, 2.9802322e-8, 2.9802326e-8, 8.940697e-8,
        1e-10, -3.0e-6,
    ];
    // Ties and values just beside them, at several binades.
    for e in [-20i32, -14, -10, 0, 3, 10, 15] {
        for m in [0u32, 1, 2, 3, 1022, 1023] {
            let base = (1.0 + m as f64 / 1024.0) * 2f64.powi(e);
            let half_unit = 2f64.powi(e - 11);
            for k in [-1.0f64, 0.0, 1.0] {
                let tie = base + half_unit;
                let x = (tie + k * tie * 2f64.powi(-23)) as f32;
                inputs.push(x);
                inputs.push(-x);
            }
        }
    }
    let shader = build_valu_cs(&[vop1(0x00A, 0, vgpr(1))]); // v_cvt_f16_f32 v0, v1
    let cases: Vec<[u32; 4]> = inputs.iter().map(|x| [x.to_bits(), 0, 0, 0]).collect();
    run_cases_on(&shader, &cases, &[("hardware", false)], |backend, _, inp, got| {
        let x = f32::from_bits(inp[0]);
        let want = f16_nearest_even(x);
        assert_eq!(got as u16, want, "{backend}: v_cvt_f16_f32({x:e} = {:#x}) = {:#06x}, want {want:#06x}", inp[0], got as u16);
    });
}

/// Whether the host fuses DXIL's FMad, which `v_fma_f32` is lowered to (the
/// console's `v_fma_f32` rounds once): 1 + 2^-12 squared less 1 + 2^-11 is
/// 2^-24 fused and 0 rounded twice.
#[test]
fn the_host_fuses_the_multiply_add_v_fma_f32_lowers_to() {
    let a = 1.0f32 + 2f32.powi(-12);
    let c = -(1.0f32 + 2f32.powi(-11));
    // v_fma_f32 v0, v1, v2, v3
    let shader = build_valu_cs(&vop3(0x14B, 0, vgpr(1), vgpr(2), vgpr(3)));
    let cases = [[a.to_bits(), a.to_bits(), c.to_bits(), 0]];
    run_cases(&shader, &cases, |backend, _, _, got| {
        let got = f32::from_bits(got);
        eprintln!("{backend}: FMad gives {got:e} (fused {:e}, rounded twice 0)", a.mul_add(a, c));
        if backend == "hardware" {
            assert_eq!(got, a.mul_add(a, c), "{backend}: the host's FMad is not fused");
        }
    });
}

/// `v_fma_mixlo_f16` rounds its sum to the nearest half (measured on RDNA2 by Leonida:
/// once, to f16): 1 * (1 + 3 * 2^-12) + 0 is 1 + 0.75 of a half's last place, 0x3c01, where
/// the host's own conversion gives 0x3c00 toward zero.
#[test]
fn fma_mixlo_f16_rounds_to_the_nearest_half() {
    // v_fma_mixlo_f16 v0, v1, v2, v3 (f32 sources)
    let shader = build_valu_cs(&[0xCC21_0000, 0x040E_0501]);
    let b = 1.0f32 + 3.0 * 2f32.powi(-12);
    let cases = [[1f32.to_bits(), b.to_bits(), 0, 0]];
    run_cases_on(&shader, &cases, &[("hardware", false)], |backend, _, _, got| {
        assert_eq!(got & 0xFFFF, 0x3C01, "{backend}: {got:#x}");
    });
}

/// `v_div_fixup_f32` against the 73 rows Leonida measured on RDNA2 (gfx1036,
/// ubiquitarianism/leonida tests/semantic/test_alu_div_fixup_f32.py): a NaN numerator or
/// denominator passes through as it is (signalling too), denormal inputs count as zeros, a
/// numerator 151 or more binades below the denominator gives a zero; source and output
/// modifiers. (quotient, denominator, numerator, abs, neg, omod, clamp, the word.)
#[test]
fn div_fixup_f32_returns_the_words_measured_on_rdna2() {
    #[allow(clippy::type_complexity)]
    let rows: &[(u32, u32, u32, u8, u8, u8, bool, u32)] = &[
        (0x3f800000, 0x3f800000, 0x7fc00022, 0, 0, 0, false, 0x7fc00022),
        (0x3f800000, 0x3f800000, 0xffc00033, 0, 0, 0, false, 0xffc00033),
        (0x3f800000, 0x3f800000, 0x7f800001, 0, 0, 0, false, 0x7f800001),
        (0x3f800000, 0x7f800007, 0x7fc00022, 0, 0, 0, false, 0x7fc00022),
        (0x7fc00099, 0x7fc00011, 0x7f800005, 0, 0, 0, false, 0x7f800005),
        (0x3f800000, 0x00000000, 0xff800009, 0, 0, 0, false, 0xff800009),
        (0x3f800000, 0x7f800000, 0x7fc00044, 0, 0, 0, false, 0x7fc00044),
        (0x3f800000, 0x7fc00011, 0x3f800000, 0, 0, 0, false, 0x7fc00011),
        (0x3f800000, 0xff800003, 0x00000000, 0, 0, 0, false, 0xff800003),
        (0x7fc00099, 0x7f800001, 0x7f800000, 0, 0, 0, false, 0x7f800001),
        (0x3f800000, 0x00000000, 0x00000000, 0, 0, 0, false, 0xffc00000),
        (0x3f800000, 0x80000000, 0x00000000, 0, 0, 0, false, 0xffc00000),
        (0x3f800000, 0x00000000, 0x80000000, 0, 0, 0, false, 0xffc00000),
        (0x3f800000, 0x80000000, 0x80000000, 0, 0, 0, false, 0xffc00000),
        (0x3f800000, 0x00000001, 0x807fffff, 0, 0, 0, false, 0xffc00000),
        (0x3f800000, 0x7f800000, 0x7f800000, 0, 0, 0, false, 0xffc00000),
        (0x3f800000, 0xff800000, 0x7f800000, 0, 0, 0, false, 0xffc00000),
        (0x3f800000, 0x7f800000, 0xff800000, 0, 0, 0, false, 0xffc00000),
        (0x3f800000, 0xff800000, 0xff800000, 0, 0, 0, false, 0xffc00000),
        (0x3f800000, 0x40000000, 0x00000000, 0, 0, 0, false, 0x00000000),
        (0x3f800000, 0xc0000000, 0x00000000, 0, 0, 0, false, 0x80000000),
        (0x3f800000, 0x40000000, 0x80000000, 0, 0, 0, false, 0x80000000),
        (0x3f800000, 0xc0000000, 0x80000000, 0, 0, 0, false, 0x00000000),
        (0x3f800000, 0x40000000, 0x80000001, 0, 0, 0, false, 0x80000000),
        (0x3f800000, 0x7f800000, 0x40000000, 0, 0, 0, false, 0x00000000),
        (0x3f800000, 0xff800000, 0x40000000, 0, 0, 0, false, 0x80000000),
        (0x3f800000, 0xff800000, 0xc0000000, 0, 0, 0, false, 0x00000000),
        (0x7fc00011, 0xff800000, 0x00000000, 0, 0, 0, false, 0x80000000),
        (0x3f800000, 0x00000000, 0x40000000, 0, 0, 0, false, 0x7f800000),
        (0x3f800000, 0x80000000, 0x40000000, 0, 0, 0, false, 0xff800000),
        (0x3f800000, 0x00000000, 0xc0000000, 0, 0, 0, false, 0xff800000),
        (0x3f800000, 0x80000000, 0xc0000000, 0, 0, 0, false, 0x7f800000),
        (0x3f800000, 0x807fffff, 0x40000000, 0, 0, 0, false, 0xff800000),
        (0x3f800000, 0x40000000, 0x7f800000, 0, 0, 0, false, 0x7f800000),
        (0x3f800000, 0xc0000000, 0x7f800000, 0, 0, 0, false, 0xff800000),
        (0x3f800000, 0x80000000, 0x7f800000, 0, 0, 0, false, 0xff800000),
        (0x3f800000, 0x4b800000, 0x00800000, 0, 0, 0, false, 0x3f800000),
        (0x3f800000, 0x4c000000, 0x00800000, 0, 0, 0, false, 0x00000000),
        (0x3f800000, 0xcc000000, 0x00800000, 0, 0, 0, false, 0x80000000),
        (0x3f800000, 0x7f7fffff, 0x34000000, 0, 0, 0, false, 0x3f800000),
        (0x3f800000, 0x7f000000, 0x33ffffff, 0, 0, 0, false, 0x00000000),
        (0x7fc00055, 0x64000000, 0x00800000, 0, 0, 0, false, 0x00000000),
        (0x7f800000, 0xe4000000, 0x00800000, 0, 0, 0, false, 0x80000000),
        (0x3f800000, 0x00800000, 0x7f000000, 0, 0, 0, false, 0x3f800000),
        (0x7fc00001, 0x40000000, 0x3f800000, 0, 0, 0, false, 0x7f800000),
        (0xffc00001, 0xc0000000, 0x3f800000, 0, 0, 0, false, 0xff800000),
        (0x7f800001, 0xc0000000, 0xbf800000, 0, 0, 0, false, 0x7f800000),
        (0xbf400000, 0x40000000, 0x40400000, 0, 0, 0, false, 0x3f400000),
        (0x3f400000, 0xc0000000, 0x40400000, 0, 0, 0, false, 0xbf400000),
        (0x7f800000, 0xc0000000, 0x3f800000, 0, 0, 0, false, 0xff800000),
        (0x00000000, 0xc0000000, 0x3f800000, 0, 0, 0, false, 0x80000000),
        (0x00000001, 0x3f800000, 0x3f800000, 0, 0, 0, false, 0x00000001),
        (0x00000001, 0xbf800000, 0x3f800000, 0, 0, 0, false, 0x80000001),
        (0x807fffff, 0xbf800000, 0xbf800000, 0, 0, 0, false, 0x007fffff),
        (0x3f800000, 0x40000000, 0x3f800000, 0, 2, 0, false, 0xbf800000),
        (0x3f800000, 0xc0000000, 0x3f800000, 2, 0, 0, false, 0x3f800000),
        (0x3f800000, 0x40000000, 0x3f800000, 2, 2, 0, false, 0xbf800000),
        (0x3f800000, 0x3f800000, 0x7fc00022, 0, 4, 0, false, 0xffc00022),
        (0x3f800000, 0x3f800000, 0xff800005, 4, 0, 0, false, 0x7f800005),
        (0x3f800000, 0x7f800003, 0x3f800000, 2, 2, 0, false, 0xff800003),
        (0xbf800000, 0xbf800000, 0x3f800000, 1, 0, 0, false, 0xbf800000),
        (0x3f400000, 0x3f800000, 0x3f800000, 0, 0, 1, false, 0x3fc00000),
        (0x3f000000, 0xbf800000, 0x3f800000, 0, 0, 2, false, 0xc0000000),
        (0x40000000, 0x3f800000, 0x3f800000, 0, 0, 3, false, 0x3f800000),
        (0x40400000, 0x3f800000, 0x3f800000, 0, 0, 0, true, 0x3f800000),
        (0x3f000000, 0xbf800000, 0x3f800000, 0, 0, 0, true, 0x00000000),
        (0x3f800000, 0x00000000, 0x00000000, 0, 0, 0, true, 0x00000000),
        (0x3f800000, 0x3f800000, 0x7f800001, 0, 0, 0, true, 0x00000000),
        (0x3f800000, 0x00000000, 0x3f800000, 0, 0, 0, true, 0x3f800000),
        (0x3f800000, 0x80000000, 0x3f800000, 0, 0, 0, true, 0x00000000),
        (0x3f800000, 0xbf800000, 0x00000000, 0, 0, 0, true, 0x00000000),
        (0x3f400000, 0x3f800000, 0x3f800000, 0, 0, 1, true, 0x3f800000),
        (0x3fc00000, 0x3f800000, 0x3f800000, 0, 0, 3, true, 0x3f400000),
    ];
    let mut wrong = Vec::new();
    for &(q, d, n, abs, neg, omod, clamp, want) in rows {
        // v_div_fixup_f32 v0, v1, v2, v3
        let op = vop3_mod(0x15F, 0, vgpr(1), vgpr(2), vgpr(3), abs, neg, omod, clamp);
        let shader = build_valu_cs(&op);
        run_cases_on(&shader, &[[q, d, n, 0]], &[("hardware", false)], |backend, _, _, got| {
            if got != want {
                wrong.push(format!(
                    "{backend}: ({q:#x}, {d:#x}, {n:#x}) abs {abs} neg {neg} omod {omod} clamp {clamp}: \
                     {got:#x}, measured {want:#x}"
                ));
            }
        });
    }
    assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), rows.len(), wrong.join("\n"));
}

/// The switches of the measured rules (`lower::Rdna2`, `VICTORY_RDNA2_*=0`) give back the
/// translation before them: `v_div_fixup_f32` with zeros only when exact, a NaN quieted, and
/// no zero for a numerator 151 binades below the denominator. (quotient, denominator,
/// numerator, the word measured on RDNA2, the word before.)
#[test]
fn div_fixup_f32_switched_off_is_as_before_the_measurements() {
    let rows: &[(u32, u32, u32, u32, u32)] = &[
        (0x3f800000, 0x00000001, 0x807fffff, 0xffc00000, 0xbf800000),
        (0x3f800000, 0x3f800000, 0x7f800001, 0x7f800001, 0x7fc00001),
        (0x3f800000, 0x4c000000, 0x00800000, 0x00000000, 0x3f800000),
    ];
    let mut wrong = Vec::new();
    for on in [true, false] {
        // v_div_fixup_f32 v0, v1, v2, v3
        let op = vop3_mod(0x15F, 0, vgpr(1), vgpr(2), vgpr(3), 0, 0, 0, false);
        let was = lower::TEST_RDNA2.replace(Some(on));
        let shader = build_valu_cs(&op);
        lower::TEST_RDNA2.set(was);
        for &(q, d, n, measured, before) in rows {
            let want = if on { measured } else { before };
            run_cases_on(&shader, &[[q, d, n, 0]], &[("hardware", false)], |backend, _, _, got| {
                if got != want {
                    wrong.push(format!("{backend} on={on}: ({q:#x}, {d:#x}, {n:#x}): {got:#x}, want {want:#x}"));
                }
            });
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Denormals and special values of the f32 operations RDNA2 fixes whatever MODE says
/// (`lower/special.rs`, measured on desktop RDNA2 by Leonida): a denormal input reads as a
/// zero of its sign, a denormal result is flushed, zeros and invalid inputs give fixed words.
#[test]
fn f32_specials_and_denormals_are_rdna2s() {
    const DEN: u32 = 0x0000_0001;
    const NDEN: u32 = 0x8000_0001;
    // (VOP1 opcode, name, input, result)
    let rows: &[(u16, &str, u32, u32)] = &[
        (0x2A, "rcp", DEN, 0x7F80_0000),
        (0x2A, "rcp", NDEN, 0xFF80_0000),
        (0x2A, "rcp", 0x8000_0000, 0xFF80_0000),
        (0x2A, "rcp", 0x7F7F_FFFF, 0x0000_0000),
        (0x2E, "rsq", 0x8000_0000, 0xFF80_0000),
        (0x2E, "rsq", 0x0000_0000, 0x7F80_0000),
        (0x2E, "rsq", 0xBF80_0000, 0xFFC0_0000),
        (0x33, "sqrt", 0x8000_0000, 0x8000_0000),
        (0x33, "sqrt", NDEN, 0x8000_0000),
        (0x33, "sqrt", 0xBF80_0000, 0xFFC0_0000),
        (0x27, "log", 0x0000_0000, 0xFF80_0000),
        (0x27, "log", 0x8000_0000, 0xFF80_0000),
        (0x27, "log", DEN, 0xFF80_0000),
        (0x27, "log", 0xBF80_0000, 0xFFC0_0000),
        (0x25, "exp", 0xC2FE_0000, 0x0000_0000), // exp2(-127)
        (0x25, "exp", 0x4300_0000, 0x7F80_0000), // exp2(128)
        (0x24, "floor", NDEN, 0x8000_0000),
        (0x22, "ceil", DEN, 0x0000_0000),
        (0x20, "fract", DEN, 0x0000_0000),
        (0x0D, "cvt_flr_i32", NDEN, 0),
    ];
    let mut wrong = Vec::new();
    for &(op, name, x, want) in rows {
        let shader = build_valu_cs(&[vop1(op, 0, vgpr(1))]);
        run_cases_on(&shader, &[[x, 0, 0, 0]], &[("hardware", false)], |backend, _, _, got| {
            if got != want {
                wrong.push(format!("{backend}: v_{name}({x:#x}) = {got:#x}, want {want:#x}"));
            }
        });
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A program that moves a typed buffer's 16-bit channels
/// (`buffer_load_format_d16_xyzw` from the table's first view,
/// `buffer_store_format_d16_xyzw` to its second) moves every pattern as it
/// is through unsigned views: half floats, the not-a-number ones among
/// them, and plain 16-bit integers (the title keeps both in such buffers;
/// the network that moves its faces reads indices this way). After
/// fxceless/victory-fork#927's test (`lower/halves.rs`).
#[test]
fn halves_go_through_a_table_as_they_are() {
    use super::host::Stride;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_UINT;
    /// MUBUF `op vdata, vaddr, s[srsrc:srsrc+3], 0 idxen`.
    const fn mubuf_idxen(op: u32, vdata: u8, vaddr: u8, srsrc: u8) -> [u32; 2] {
        [
            0x38 << 26 | op << 18 | 1 << 13,
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8 | vaddr as u32,
        ]
    }
    const LOAD_D16_XYZW: u32 = 0x83;
    const STORE_D16_XYZW: u32 = 0x87;
    const THREADS: u32 = 32;
    // The table's second descriptor, 0x20 bytes on.
    let mut second = s_load_dwordx4(12, 4);
    second[1] |= 0x20;
    let mut words = vec![s_mov_b32(5, 0x80)];
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    words.extend_from_slice(&second);
    // v[1:2] = first[thread] (four halves), second[thread] = v[1:2].
    words.extend_from_slice(&mubuf_idxen(LOAD_D16_XYZW, 1, 0, 8));
    words.extend_from_slice(&mubuf_idxen(STORE_D16_XYZW, 1, 0, 12));
    words.push(S_ENDPGM);
    let view = |kind: ResourceType, table_offset_dwords: u32| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: table_offset_dwords / 8,
        stride: 4,
        dwords: 4,
        user_data: 4,
        slot: 1,
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
        ],
        used: vec![view(ResourceType::Srv, 0), view(ResourceType::Uav, 8)],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1,
            threads: [THREADS, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let lowered = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .expect("lower");
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: res.root_indexed_views,
        approximate: false,
    };
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut dxil = shader.dxil.clone();
        v.validate(&mut dxil).expect("DXIL validation failed");
    }
    // Four halves a thread: numbers, both zeros, subnormals, infinities,
    // not-a-numbers of both signs, and integers past the largest number's
    // pattern, as indices are.
    const SPECIAL: [u16; 16] = [
        0x0000, 0x0001, 0x03ff, 0x0400, 0x3c00, 0x7bff, 0x7c00, 0x7c01, 0x7e00, 0x7fff, 0x8000, 0x8001, 0xbc00, 0xfc00,
        0xfc01, 0xffff,
    ];
    let halves: Vec<u16> = (0..4 * THREADS as usize)
        .map(|i| match i {
            0..16 => SPECIAL[i],
            _ => (i as u16).wrapping_mul(0x0203).wrapping_add(0x7b00),
        })
        .collect();
    let data: Vec<u32> = halves.chunks(2).map(|pair| u32::from(pair[0]) | u32::from(pair[1]) << 16).collect();
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {label} device; skipped");
            continue;
        };
        let (root, pso) = host
            .compute_pipeline(&shader)
            .unwrap_or_else(|e| panic!("{label}: compute_pipeline failed: {e}"));
        let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        for u in &shader.user_data {
            ud[u.index as usize] = match (u.root, u.slot) {
                (RootType::Table, 1) => 0,
                other => panic!("unexpected user data {other:?}"),
            };
        }
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud))],
                    views: &[
                        View::Buffer {
                            data: &data,
                            stride: Stride::Format(DXGI_FORMAT_R16G16B16A16_UINT, 8),
                        },
                        View::HalfUintUav(THREADS),
                    ],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .unwrap_or_else(|e| panic!("{label}: dispatch failed: {e}"));
        assert_eq!(out[0], data, "{label}: the halves stored are the halves loaded");
        eprintln!("{label}: every half moved as it is");
        ran += 1;
    }
    assert!(ran > 0, "no SM 6.6 device available");
}
