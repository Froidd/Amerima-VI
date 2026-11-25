//! Wave sums of doubles and of 16-bit floats in a console wave64 compute program on a host of
//! 32-lane waves, where not every lane runs them: inside a lane branch that one host wave's
//! lanes take and the other's not, and inside a loop that the lanes leave at different
//! iterations. Each is translated by the cascade of forms ([`super::emit`]) and run on the
//! hardware adapter as two host waves of 32; every thread's result is checked bit for bit
//! against the console's tree of additions, with terms whose sum depends on that order.

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, lower, validator};
use crate::dxbc::Container;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// A wave64 compute program of 64 threads (one console wave; the thread index in v0) with 4
/// root constants in s0..s3 and a raw UAV's descriptor loaded into s[8:11], then `body`.
fn native(body: &[u32]) -> NativeProgram {
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25, // s_load_dwordx4 s[8:11], s[4:5], 0
    ];
    words.extend_from_slice(body);
    words.push(S_ENDPGM);
    NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 32,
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
            rsrc2: 5 << 1, // 5 user SGPRs: s0..s4
            threads: [64, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `native` through the cascade of forms for a host of 32-lane waves: the shader (validated
/// by `dxil.dll` when present) and the form that won.
fn translated(native: &NativeProgram) -> Result<(HostShader, Option<String>), ShaderError> {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, native).expect("io::raise");
    let c = Container {
        digest: [0; 16],
        version: (1, 0),
        size: 0,
        parts: Vec::new(),
    };
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let r = super::emit(&c, native, &p, &st, &io, &res);
    lower::TEST_HOST_WAVE.set(was);
    let form = super::take_wave_form().map(|f| f.form);
    let shader = r?;
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    Ok((shader, form))
}

/// `native` lowered as it is, each lane taking its own branches (no other form), for a host
/// of 32-lane waves.
fn per_lane(native: &NativeProgram) -> Result<(), ShaderError> {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, native).expect("io::raise");
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let r = lower::lower(&lower::Parts {
        native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    });
    lower::TEST_HOST_WAVE.set(was);
    lower::take_needs();
    r.map(|_| ())
}

/// Runs `shader` once per set of root constants (one group of 64 threads) on the hardware
/// adapter and gives each set's first `dwords` dwords of the UAV; `None` without a hardware
/// adapter that takes it.
fn run(shader: &HostShader, cases: &[[u32; 4]], dwords: u32) -> Option<Vec<Vec<u32>>> {
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return None;
    };
    let (root, pso) = match host.compute_pipeline(shader) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("the hardware device does not take this program (waves of 32?): {e}; not run");
            return None;
        }
    };
    let mut out = Vec::new();
    for case in cases {
        let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        for u in &shader.user_data {
            ud[u.index as usize] = match (u.root, u.slot) {
                (RootType::Constants, 0) => case[u.dword as usize],
                (RootType::Table, 1) => 0,
                other => panic!("unexpected user data {other:?}"),
            };
        }
        let views = [View::RawUav(dwords)];
        let r = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud))],
                    views: &views,
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
        out.push(r[0][..dwords as usize].to_vec());
    }
    Some(out)
}

/// VOP3 `v_cndmask_b32 vD, vD, vS, s[m:m+1]`.
fn cndmask(d: u32, s: u32, m: u32) -> [u32; 2] {
    [0xD501_0000 | d, (0x100 + d) | (0x100 + s) << 9 | m << 18]
}

/// `buffer_store_dword v{data}, v{addr}, s[8:11], 0 offen offset:{offset}`.
fn store(data: u32, addr: u32, offset: u32) -> [u32; 2] {
    [0x38 << 26 | 0x1C << 18 | 1 << 12 | offset, 0x80 << 24 | 2 << 16 | data << 8 | addr]
}

/// `WaveActiveSum` of a double as the console compiler expands it in a whole-wave section
/// (`lane_tests::double_sum_program`): each lane takes its term (dwords v`lo`, v`hi`) where
/// the mask s[`m`:`m`+1] holds and +0 elsewhere, then adds its neighbour's partial sum read by
/// DPP8, `row_mirror`, `v_permlanex16_b32` and `v_readlane_b32` of lane 32; lane 0's sum goes
/// to s[18:19]. `and`: the mask is s[`and`:`and`+1] ANDed with the saved EXEC, into s[16:17].
fn double_section(lo: u32, hi: u32, and: Option<u32>) -> Vec<u32> {
    let mut w = vec![
        0xBE86_25C1, // s_or_saveexec_b64 s[6:7], -1
        0x7E04_0280, // v_mov_b32 v2, 0
        0x7E06_0280, // v_mov_b32 v3, 0
    ];
    let m = match and {
        Some(s) => {
            w.push(0x8790_0600 | s); // s_and_b64 s[16:17], s[s:s+1], s[6:7]
            16
        }
        None => 6,
    };
    w.extend(cndmask(2, lo, m));
    w.extend(cndmask(3, hi, m));
    for sel in [0x00DE_54C1, 0x0093_6012, 0x0000_0924] {
        w.extend_from_slice(&[
            0x7E08_02E9,
            sel << 8 | 0x02, // v_mov_b32 v4, v2 dpp8
            0x7E0A_02E9,
            sel << 8 | 0x03, // v_mov_b32 v5, v3 dpp8
            0xD564_0002,
            0x0002_0504, // v_add_f64 v[2:3], v[4:5], v[2:3]
        ]);
    }
    w.extend_from_slice(&[
        0x7E08_02FA,
        0xFF09_4002, // v_mov_b32 v4, v2 row_mirror bound_ctrl:1
        0x7E0A_02FA,
        0xFF09_4003, // v_mov_b32 v5, v3 row_mirror bound_ctrl:1
        0xD564_0002,
        0x0002_0504, // v_add_f64 v[2:3], v[4:5], v[2:3]
        0xD778_0004,
        0x0201_0102, // v_permlanex16_b32 v4, v2, 0, 0
        0xD778_0005,
        0x0201_0103, // v_permlanex16_b32 v5, v3, 0, 0
        0xD564_0002,
        0x0002_0504, // v_add_f64 v[2:3], v[4:5], v[2:3]
        0xD760_0012,
        0x0001_4102, // v_readlane_b32 s18, v2, 32
        0xD760_0013,
        0x0001_4103, // v_readlane_b32 s19, v3, 32
        0xD564_0002,
        0x0002_0412, // v_add_f64 v[2:3], s[18:19], v[2:3]
        0xD760_0012,
        0x0001_0102, // v_readlane_b32 s18, v2, 0
        0xD760_0013,
        0x0001_0103, // v_readlane_b32 s19, v3, 0
        0xBEFE_0406, // s_mov_b64 exec, s[6:7]
    ]);
    w
}

/// `if (lo <= t && t < hi)` (lo = s2 & 0xff, hi = s2 >> 8): EXEC saved in s[12:13] and the
/// branch past `inside` when no lane is left (`s_cbranch_execz`), EXEC back after it.
fn lane_branch(inside: &[u32]) -> Vec<u32> {
    let mut w = vec![
        0x8716_FF02,
        0x0000_00FF, // s_and_b32 s22, s2, 0xff
        0x9017_8802, // s_lshr_b32 s23, s2, 8
        0x7D86_0016, // v_cmp_le_u32 vcc, s22, v0
        0xD4C4_0018,
        0x0002_0017, // v_cmp_gt_u32 s[24:25], s23, v0
        0x87EA_186A, // s_and_b64 vcc, vcc, s[24:25]
        0xBE8C_246A, // s_and_saveexec_b64 s[12:13], vcc
        0xBF88_0000 | inside.len() as u32, // s_cbranch_execz past `inside`
    ];
    w.extend_from_slice(inside);
    w.push(0xBEFE_040C); // s_mov_b64 exec, s[12:13]
    w
}

/// Whether thread `t` takes [`lane_branch`] with s2 = `s2`.
fn inside(t: u32, s2: u32) -> bool {
    (s2 & 0xFF) <= t && t < s2 >> 8
}

/// The console's sum of 64 lanes' doubles: lanes 2k and 2k+1, then pairs, ... then the two
/// halves of the wave.
fn tree(terms: &[f64]) -> f64 {
    let mut tree = terms.to_vec();
    while tree.len() > 1 {
        tree = tree.chunks(2).map(|c| c[0] + c[1]).collect();
    }
    tree[0]
}

/// Thread t's double: low dword t * 0x9e3779b9 + `k`, high dword `base` + (t << `shift`) +
/// (`k` << 20).
fn term(t: u32, k: u32, shift: u32, base: u32) -> f64 {
    let lo = t.wrapping_mul(0x9E37_79B9).wrapping_add(k);
    let hi = base.wrapping_add(k << 20).wrapping_add(t << shift);
    f64::from_bits(u64::from(hi) << 32 | u64::from(lo))
}

/// `WaveActiveSum` of a double inside a lane branch, over the lanes of the branch above s0
/// (`s0 < t`). Every thread first marks dword 3t + 2 (0xdead); in the branch each thread stores
/// `v_cvt_f32_f64` of the sum there; after the branch every thread stores the sum's two dwords
/// (a scalar, s[20:21], 0 before the branch) to dwords 3t and 3t + 1. On the console the wave
/// runs the branch when some lane takes it, so every lane sees the sum after it, the lanes
/// that did not take the branch too: a skip the code after it can see, which only the
/// wave-wide form keeps.
fn double_in_a_branch() -> NativeProgram {
    let mut body = double_section(19, 20, Some(26));
    body.extend_from_slice(&[
        0xBE94_0312, // s_mov_b32 s20, s18
        0xBE95_0313, // s_mov_b32 s21, s19
        0x7E10_1E14, // v_cvt_f32_f64 v8, s[20:21]
    ]);
    body.extend(store(8, 9, 8));
    let mut words = vec![
        0xBE8E_03FF,
        0x9E37_79B9, // s_mov_b32 s14, 0x9e3779b9
        0xD569_0013,
        0x0000_1D00, // v_mul_lo_u32 v19, v0, s14
        0x3428_0001, // v_lshlrev_b32 v20, s1, v0
        0x4A28_2803, // v_add_nc_u32 v20, s3, v20
        0xD569_0009,
        0x0001_1900, // v_mul_lo_u32 v9, v0, 12
        0x7E14_02FF,
        0x0000_DEAD, // v_mov_b32 v10, 0xdead
    ];
    words.extend(store(10, 9, 8));
    words.extend_from_slice(&[
        0xBE94_0380, // s_mov_b32 s20, 0
        0xBE95_0380, // s_mov_b32 s21, 0
        0xD4C1_001A,
        0x0002_0000, // v_cmp_lt_u32 s[26:27], s0, v0
    ]);
    words.extend(lane_branch(&body));
    words.extend_from_slice(&[
        0x7E0C_0214, // v_mov_b32 v6, s20
        0x7E0E_0215, // v_mov_b32 v7, s21
    ]);
    words.extend(store(6, 9, 0));
    words.extend(store(7, 9, 4));
    native(&words)
}

/// (s1, s3) pairs: normal doubles of exponents 1 to 16, and denormals.
const SCALES: [(u32, u32); 2] = [(18, 0x4000_0000), (0, 0)];

/// (lo, hi) of the lane branch: every lane, none, the lower host wave's lanes only, the upper
/// one's only, a part of each, one lane on each side of the halves' border.
const SPANS: [(u32, u32); 7] = [(0, 64), (0, 0), (0, 20), (40, 64), (10, 50), (31, 33), (33, 34)];

#[test]
fn a_wave_sum_of_doubles_in_a_lane_branch_is_the_consoles_tree_bit_for_bit() {
    let native = double_in_a_branch();
    // each lane on its own cannot meet the other host wave inside the branch
    let alone = per_lane(&native);
    assert!(
        matches!(&alone, Err(ShaderError::Unsupported { what, .. }) if *what == "a wave sum of doubles where not every lane runs"),
        "{alone:?}"
    );
    let (shader, form) = translated(&native).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(form.as_deref(), Some("wave-wide branches"));
    let mut cases = Vec::new();
    for (shift, base) in SCALES {
        for (lo, hi) in SPANS {
            for above in [u32::MAX, 0, 5, 37] {
                cases.push([above, shift, lo | hi << 8, base]);
            }
        }
    }
    let Some(out) = run(&shader, &cases, 192) else {
        return;
    };
    for (case, got) in cases.iter().zip(&out) {
        let [above, shift, s2, base] = *case;
        let terms: Vec<f64> = (0..64)
            .map(|l| if inside(l, s2) && above < l { term(l, 0, shift, base) } else { 0.0 })
            .collect();
        let sum = tree(&terms);
        if s2 == 64 << 8 && above == 0 && base != 0 {
            let in_a_row: f64 = terms.iter().sum();
            let halves = terms[..32].iter().sum::<f64>() + terms[32..].iter().sum::<f64>();
            assert_ne!(sum.to_bits(), in_a_row.to_bits(), "these terms tell the tree from a row");
            assert_ne!(sum.to_bits(), halves.to_bits(), "these terms tell the tree from halves in a row");
        }
        let any = (0..64).any(|l| inside(l, s2));
        let bits = if any { sum.to_bits() } else { 0 };
        for t in 0..64u32 {
            let k = 3 * t as usize;
            let mark = if inside(t, s2) { (sum as f32).to_bits() } else { 0xDEAD };
            assert_eq!(
                got[k..k + 3],
                [bits as u32, (bits >> 32) as u32, mark],
                "case {case:08x?} thread {t}: {sum:e}"
            );
        }
    }
    eprintln!("ran on the hardware device: {} cases, every thread the console's sum", cases.len());
}

/// A loop the lanes leave at different iterations, as the title's ray march over froxels
/// does (a sum of doubles counting the lanes still in it, each iteration): lane t stays for
/// k + 1 iterations, k = ((t >> s0) & 7) ^ s2. Each iteration i the lanes still in the loop
/// take the double of low dword t * 0x9e3779b9 + i and high dword s3 + (t << s1) + (i << 20),
/// sum it over the wave and store the sum's two dwords to dwords 2 (64 i + t) and the next.
/// The loop's exit is the compiler's: the leaving lanes come out of the mask of those in the
/// loop (`s_andn2_b64`), and the wave goes round again while some lane is left
/// (`s_cbranch_scc1`), through a block that restores EXEC and counts.
fn double_in_a_loop() -> NativeProgram {
    let mut words = vec![
        0x2C16_0000, // v_lshrrev_b32 v11, s0, v0
        0x3616_1687, // v_and_b32 v11, 7, v11
        0x3A16_1602, // v_xor_b32 v11, s2, v11
        0xBE8E_03FF,
        0x9E37_79B9, // s_mov_b32 s14, 0x9e3779b9
        0xD569_0013,
        0x0000_1D00, // v_mul_lo_u32 v19, v0, s14
        0x3428_0001, // v_lshlrev_b32 v20, s1, v0
        0x3412_0083, // v_lshlrev_b32 v9, 3, v0
        0xBE9A_047E, // s_mov_b64 s[26:27], exec
        0xBE9E_0380, // s_mov_b32 s30, 0
        0xBF82_0002, // s_branch to the loop's head
        // back:
        0x87FE_1A18, // s_and_b64 exec, s[24:25], s[26:27]
        0x811E_811E, // s_add_i32 s30, s30, 1
    ];
    let back = words.len();
    // head:
    words.extend_from_slice(&[
        0x4A18_261E, // v_add_nc_u32 v12, s30, v19
        0x8F1F_941E, // s_lshl_b32 s31, s30, 20
        0x801F_031F, // s_add_u32 s31, s31, s3
        0x4A1A_281F, // v_add_nc_u32 v13, s31, v20
    ]);
    words.extend(double_section(12, 13, None));
    words.extend_from_slice(&[
        0x7E0C_0212, // v_mov_b32 v6, s18
        0x7E0E_0213, // v_mov_b32 v7, s19
        0x8F1F_891E, // s_lshl_b32 s31, s30, 9
        0x4A1C_121F, // v_add_nc_u32 v14, s31, v9
    ]);
    words.extend(store(6, 14, 0));
    words.extend(store(7, 14, 4));
    words.extend_from_slice(&[
        0xBE98_047E, // s_mov_b64 s[24:25], exec
        0x7DA4_161E, // v_cmpx_eq_u32 exec, s30, v11
        0x8A9A_7E1A, // s_andn2_b64 s[26:27], s[26:27], exec
    ]);
    let to_back = back as i32 - 2 - (words.len() as i32 + 1);
    words.push(0xBF85_0000 | (to_back as u32 & 0xFFFF)); // s_cbranch_scc1 back
    native(&words)
}

#[test]
fn a_wave_sum_of_doubles_in_a_loop_the_lanes_leave_apart_is_the_consoles_tree_bit_for_bit() {
    let native = double_in_a_loop();
    // Each lane on its own: the loop's block is not one every lane runs (the lanes that have
    // left do not run it again), so the halves cannot meet there. (It counted as one before
    // 2026-11-25: the exchange stood in the loop while the half whose lanes had all left
    // waited at the next barrier.)
    let alone = per_lane(&native);
    assert!(
        matches!(&alone, Err(ShaderError::Unsupported { what, .. }) if *what == "a wave sum of doubles where not every lane runs"),
        "{alone:?}"
    );
    let (shader, form) = translated(&native).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(form.as_deref(), Some("wave-wide branches"));
    // (s0, s2): the lower half leaves first, the upper half first, the lower half after one
    // iteration and the upper after two, all after one, lanes of every count in both halves
    let mut cases = Vec::new();
    for (shift, base) in SCALES {
        for (s0, s2) in [(3, 0), (3, 7), (5, 0), (6, 0), (0, 0), (1, 5)] {
            cases.push([s0, shift, s2, base]);
        }
    }
    let Some(out) = run(&shader, &cases, 1024) else {
        return;
    };
    for (case, got) in cases.iter().zip(&out) {
        let [s0, shift, s2, base] = *case;
        let stays = |t: u32| ((t >> s0) & 7) ^ s2;
        for i in 0..8u32 {
            let terms: Vec<f64> =
                (0..64).map(|l| if i <= stays(l) { term(l, i, shift, base) } else { 0.0 }).collect();
            let sum = tree(&terms).to_bits();
            for t in 0..64u32 {
                let k = 2 * (64 * i + t) as usize;
                let want = if i <= stays(t) { [sum as u32, (sum >> 32) as u32] } else { [0, 0] };
                assert_eq!(got[k..k + 2], want, "case {case:x?} iteration {i} thread {t}");
            }
        }
    }
    eprintln!("ran on the hardware device: {} cases, every thread's sum in every iteration", cases.len());
}

/// 16-bit float `a + b` as `v_add_f16` gives it, for normal numbers and zeros.
fn add_halves(a: u16, b: u16) -> u16 {
    let wide = |h: u16| {
        if h == 0 {
            return 0.0;
        }
        assert!(h >> 10 != 0 && h >> 10 < 31, "{h:#x}");
        f32::from_bits((u32::from(h >> 10) + 112) << 23 | u32::from(h & 0x3FF) << 13)
    };
    let f = wide(a) + wide(b);
    if f == 0.0 {
        return 0;
    }
    let b = f.to_bits();
    let h = ((b >> 23) - 112) << 10 | (b >> 13 & 0x3FF);
    let rest = b & 0x1FFF;
    (h + u32::from(rest > 0x1000 || rest == 0x1000 && h & 1 == 1)) as u16
}

/// `WaveActiveSum` of 16-bit floats (thread t's 0x3c00 + 37 t: 1.0 and up, with odd mantissas,
/// so that additions round) inside a lane branch, into s7 (0 before the branch); after the
/// branch every thread stores s7 to dword t.
#[test]
fn a_wave_sum_of_halves_in_a_lane_branch_is_the_consoles_tree_bit_for_bit() {
    let mut words = vec![
        0x340C_0085, // v_lshlrev_b32 v6, 5, v0
        0x340E_0082, // v_lshlrev_b32 v7, 2, v0
        0x4A0E_0F06, // v_add_nc_u32 v7, v6, v7
        0x4A0E_0F00, // v_add_nc_u32 v7, v0, v7
        0x4A0E_0EFF,
        0x0000_3C00, // v_add_nc_u32 v7, 0x3c00, v7
        0xBE87_0380, // s_mov_b32 s7, 0
    ];
    // (the wave OR's words with v_add_f16 for v_or_b32: opcode 50 for 28)
    let section: Vec<u32> = super::wave::WAVE_OR_V7_TO_S7
        .iter()
        .map(|&w| if w >> 25 == 28 { w & 0x01FF_FFFF | 50 << 25 } else { w })
        .collect();
    words.extend(lane_branch(&section));
    words.extend_from_slice(&[
        0x7E02_0207, // v_mov_b32 v1, s7
        0x3412_0082, // v_lshlrev_b32 v9, 2, v0
    ]);
    words.extend(store(1, 9, 0));
    let native = native(&words);
    let alone = per_lane(&native);
    assert!(
        matches!(&alone, Err(ShaderError::Unsupported { what, .. }) if *what == "a wave sum of 16-bit floats where not every lane runs"),
        "{alone:?}"
    );
    let (shader, form) = translated(&native).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(form.as_deref(), Some("wave-wide branches"));
    let cases: Vec<[u32; 4]> = SPANS.iter().map(|&(lo, hi)| [0, 0, lo | hi << 8, 0]).collect();
    let Some(out) = run(&shader, &cases, 64) else {
        return;
    };
    for (case, got) in cases.iter().zip(&out) {
        let s2 = case[2];
        let terms: Vec<u16> = (0..64u16).map(|t| if inside(u32::from(t), s2) { 0x3C00 + 37 * t } else { 0 }).collect();
        let mut tree = terms.clone();
        while tree.len() > 1 {
            tree = tree.chunks(2).map(|c| add_halves(c[0], c[1])).collect();
        }
        if s2 == 64 << 8 {
            let in_a_row = terms.iter().copied().reduce(add_halves).unwrap();
            assert_ne!(tree[0], in_a_row, "these terms tell the tree from another order");
        }
        for t in 0..64 {
            assert_eq!(got[t], u32::from(tree[0]), "case {case:x?} thread {t}");
        }
    }
    eprintln!("ran on the hardware device: {} cases, every thread the console's sum", cases.len());
}
