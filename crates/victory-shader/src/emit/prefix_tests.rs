//! A group-wide prefix sum of console wave64 compute programs on a host of 32-lane waves, in
//! the shape of the ray-tracing structure builder's scans (`XboxBvhBuilder.dll`: compute
//! 39321a95223001ed, 77360df21e12ea43, 9fc111d3be79364f). Each console wave sums its lanes
//! inside each 32-lane half (`ds_swizzle` doubling steps under constant lane masks), adds lane
//! 31's sum to the upper half (`v_readlane`, a mask holding lanes 32..63), and its lane 63
//! (`v_mbcnt` gives the lane number) writes the wave's total to LDS; after `s_barrier` every
//! wave but the first adds up the totals of the waves before it in a loop it leaves at its own
//! wave number, carrying the sum in a scalar through `v_readfirstlane`.
//!
//! On a 32-lane host a console wave is two host waves that exchange through LDS
//! (`lower::Lower`'s `exchange`), which needs every lane where they exchange; the first-lane
//! read in the loop needs nothing from the other host wave, since every lane in the loop holds
//! the same sum (`lower::lane_uniform`: an LDS read at a scalar address). Lowered, validated by
//! `dxil.dll` when present, and run on the host GPU when it takes waves of 32; every thread's
//! result is checked against the console's.

use super::host::{Dispatch, Host, Root, Stride, View};
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
const S_WAITCNT_LGKM: u32 = 0xBF8C_C07F;

/// A branch to word `target` from the branch at word `at` (`s_cbranch_*` / `s_branch`).
fn branch(op: u32, at: usize, target: usize) -> u32 {
    let delta = target as i32 - (at as i32 + 1);
    op | (delta as u32 & 0xFFFF)
}

/// The scan for a group of `threads` (a power of two, 128 to 512) console threads in x: thread
/// t of group g reads dword g * threads + t of the raw buffer at heap index 0 and writes the
/// sum of the group's dwords up to its own to the same dword of the raw UAV at heap index 1;
/// the group's last thread writes the group's total to dword `s0` (a root constant) + g.
/// Group id x in s5, the table in s4.
fn scan(threads: u32) -> NativeProgram {
    let k = threads.trailing_zeros();
    let mut w: Vec<u32> = vec![
        0xBE86_0304, // s_mov_b32 s6, s4
        0xBE87_0380, // s_mov_b32 s7, 0
        0xF408_0203,
        0xFA00_0000, // s_load_dwordx4 s[8:11], s[6:7], 0
        0xF408_0303,
        0xFA00_0020, // s_load_dwordx4 s[12:15], s[6:7], 0x20
        S_WAITCNT_LGKM,
        0x8F10_8005 | k << 8, // s_lshl_b32 s16, s5, k
        0xD747_0001,
        0x020A_0010, // v_add_lshl_u32 v1, s16, v0, 2
        0xE030_1000,
        0x8002_0201, // buffer_load_dword v2, v1, s[8:11], 0 offen
        0xBF8C_3F70, // s_waitcnt vmcnt(0)
        0x7E0C_0302, // v_mov_b32 v6, v2
    ];
    // inside each 32-lane half: lane l adds the sum of the block of 2^n lanes before it
    for (offset, mask) in [(30, 0xAAAA_AAAAu32), (60, 0xCCCC_CCCC), (120, 0xF0F0_F0F0), (240, 0xFF00_FF00), (480, 0xFFFF_0000)] {
        w.extend_from_slice(&[
            0xD8D4_0000 | offset,
            0x0700_0006, // ds_swizzle_b32 v7, v6 offset:offset
            S_WAITCNT_LGKM,
            0xBE94_03FF,
            mask, // s_mov_b32 s20, mask
            0xBE95_03FF,
            mask, // s_mov_b32 s21, mask
            0xD501_0007,
            0x0052_0E80, // v_cndmask_b32 v7, 0, v7, s[20:21]
            0x4A0C_0D07, // v_add_nc_u32 v6, v7, v6
        ]);
    }
    w.extend_from_slice(&[
        // the upper half adds lane 31's sum
        0xBE94_0380, // s_mov_b32 s20, 0
        0xBE95_03C1, // s_mov_b32 s21, -1
        0xD760_0016,
        0x0001_3F06, // v_readlane_b32 s22, v6, 31
        0xD501_0008,
        0x0050_2C80, // v_cndmask_b32 v8, 0, s22, s[20:21]
        0x4A0C_0D08, // v_add_nc_u32 v6, v8, v6
        // the lane number, the wave number
        0xD765_0007,
        0x0001_00C1, // v_mbcnt_lo_u32_b32 v7, -1, 0
        0xD766_0009,
        0x0002_0EC1, // v_mbcnt_hi_u32_b32 v9, -1, v7
        0x2C0E_0086, // v_lshrrev_b32 v7, 6, v0
        // lane 63 writes the wave's total to LDS[wave]
        0xBE96_047E, // s_mov_b64 s[22:23], exec
        0x7DA4_12BF, // v_cmpx_eq_u32 exec, 63, v9
        0x3410_0E82, // v_lshlrev_b32 v8, 2, v7
        0xD834_0000,
        0x0000_0608, // ds_write_b32 v8, v6
        0xBEFE_0416, // s_mov_b64 exec, s[22:23]
        S_WAITCNT_LGKM,
        0xBF8A_0000, // s_barrier
        0x7E10_0280, // v_mov_b32 v8, 0
        0xBE96_047E, // s_mov_b64 s[22:23], exec
        0x7DAA_0E80, // v_cmpx_ne_u32 exec, 0, v7
    ]);
    let skip = w.len();
    w.extend_from_slice(&[
        0, // s_cbranch_execz end
        0xBE98_047E, // s_mov_b64 s[24:25], exec
        0xBE92_0380, // s_mov_b32 s18, 0
        0xBE91_0380, // s_mov_b32 s17, 0
    ]);
    let to_head = w.len();
    w.push(0); // s_branch head
    let latch = w.len();
    w.extend_from_slice(&[
        0x87FE_1810, // s_and_b64 exec, s[16:17], s[24:25]
        0x7E22_0508, // v_readfirstlane_b32 s17, v8
    ]);
    let head = w.len();
    w.extend_from_slice(&[
        0x8F10_8212, // s_lshl_b32 s16, s18, 2
        0x8112_8112, // s_add_i32 s18, s18, 1
        0x7E10_0210, // v_mov_b32 v8, s16
        0xD8D8_0000,
        0x0800_0008, // ds_read_b32 v8, v8
        S_WAITCNT_LGKM,
        0x4A10_1011, // v_add_nc_u32 v8, s17, v8
        0xBE90_047E, // s_mov_b64 s[16:17], exec
        0x7DA4_0E12, // v_cmpx_eq_u32 exec, s18, v7 (the lanes that leave)
        0x8A98_7E18, // s_andn2_b64 s[24:25], s[24:25], exec
    ]);
    let back = w.len();
    w.push(0); // s_cbranch_scc1 latch
    let end = w.len();
    w.extend_from_slice(&[
        0xBEFE_0416, // s_mov_b64 exec, s[22:23]
        0x4A0C_0D08, // v_add_nc_u32 v6, v8, v6
        0xE070_1000,
        0x8003_0601, // buffer_store_dword v6, v1, s[12:15], 0 offen
        0x7D84_00FF,
        threads - 1, // v_cmp_eq_u32 vcc, threads - 1, v0
        0xBE96_246A, // s_and_saveexec_b64 s[22:23], vcc
    ]);
    let last = w.len();
    w.extend_from_slice(&[
        0, // s_cbranch_execz done
        0x8113_0500, // s_add_i32 s19, s0, s5
        0x8F13_8213, // s_lshl_b32 s19, s19, 2
        0x7E14_0213, // v_mov_b32 v10, s19
        0xE070_1000,
        0x8003_060A, // buffer_store_dword v6, v10, s[12:15], 0 offen
    ]);
    let done = w.len();
    w.push(S_ENDPGM);
    w[skip] = branch(0xBF88_0000, skip, end);
    w[to_head] = branch(0xBF82_0000, to_head, head);
    w[back] = branch(0xBF85_0000, back, latch);
    w[last] = branch(0xBF88_0000, last, done);
    native(&w, threads)
}

/// A console wave64 compute program of `threads` threads in x with 4 root constants in s0..s3,
/// a descriptor table in s4 (a raw buffer at index 0, a raw UAV at index 1), the group id x in
/// s5 and 512 bytes of LDS.
fn native(words: &[u32], threads: u32) -> NativeProgram {
    let table = |kind, offset| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords: offset,
        lower_bound: 0,
        stride: 0,
        dwords: 4,
        user_data: 4,
        slot: 1,
    };
    NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 16,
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
        used: vec![table(ResourceType::Srv, 0), table(ResourceType::Uav, 8)],
        io: StageIo::Cs(ComputeIo {
            // 5 user SGPRs (s0..s4), the group id x (s5), 512 bytes of LDS
            rsrc2: 5 << 1 | 1 << 7 | 1 << 15,
            threads: [threads, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `native` lowered for a host of 32-lane waves, validated when `dxil.dll` is there, with the
/// wave size it asks of the host.
fn lowered(native: &NativeProgram) -> Result<(HostShader, Option<u32>), ShaderError> {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, native).expect("io::raise");
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let lowered = lower::lower(&lower::Parts {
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
    let lowered = lowered?;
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
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    Ok((shader, lowered.wave_size))
}

/// Runs `shader` over `groups` groups with `input` in the raw buffer, root constant s0 = `s0`
/// and a UAV of `out` dwords; the UAV's dwords, or None (and a line) without a device that
/// takes the program.
fn run(shader: &HostShader, groups: u32, input: &[u32], s0: u32, out: u32) -> Option<Vec<u32>> {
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
    let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    for u in &shader.user_data {
        if let (RootType::Constants, 0, 0) = (u.root, u.slot, u.dword) {
            ud[u.index as usize] = s0;
        }
    }
    let views = [View::Buffer { data: input, stride: Stride::Raw }, View::RawUav(out)];
    let got = host
        .dispatch(&root, &pso, &Dispatch { roots: vec![(0, Root::Constants(ud))], views: &views, samplers: &[], groups: [groups, 1, 1] })
        .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
    Some(got[0].clone())
}

/// The console's results of [`scan`]: per thread the sum of its group's inputs up to its own
/// (wrapping), then per group its total.
fn console_scan(input: &[u32], threads: usize) -> Vec<u32> {
    let mut out = vec![0u32; input.len()];
    let mut totals = Vec::new();
    for (g, chunk) in input.chunks(threads).enumerate() {
        let mut sum = 0u32;
        for (t, &x) in chunk.iter().enumerate() {
            sum = sum.wrapping_add(x);
            out[g * threads + t] = sum;
        }
        totals.push(sum);
    }
    out.extend(totals);
    out
}

#[test]
fn a_group_prefix_sum_of_several_console_waves_is_the_consoles_on_32_lane_waves() {
    const GROUPS: u32 = 3;
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for threads in [128u32, 256, 512] {
        let native = scan(threads);
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let names: Vec<&str> = p.blocks.iter().flat_map(|b| &b.insts).map(|i| i.name()).collect();
        for want in ["ds_swizzle_b32", "v_readlane_b32", "v_mbcnt_hi_u32_b32", "ds_write_b32", "s_barrier", "ds_read_b32", "v_readfirstlane_b32"] {
            assert!(names.contains(&want), "{want} not decoded: {names:?}");
        }
        let (shader, wave) = lowered(&native).unwrap_or_else(|e| panic!("{threads} threads: {e}"));
        assert_eq!(wave, Some(32), "{threads} threads: the host's waves of 32");
        let n = (threads * GROUPS) as usize;
        // Distinct inputs, large enough that sums wrap: a sum that took a lane, half or wave
        // for another, or a wave's total twice, comes out different.
        let hashed: Vec<u32> = (0..n as u32).map(|i| i.wrapping_mul(0x9E37_79B9) ^ (i << 7) ^ 0x5bd1_e995).collect();
        // One input set: a single lane at a time on either side of a half and wave boundary
        // (31/32, 63/64) is seen by exactly the threads after it.
        let mut spikes = vec![0u32; n];
        for (k, at) in [31usize, 32, 63, 64, 95, 127].into_iter().enumerate() {
            spikes[at.min(threads as usize - 1)] |= 1 << k;
            spikes[threads as usize + (at + 64).min(threads as usize - 1)] |= 1 << (k + 8);
        }
        for (name, input) in [("hashed", &hashed), ("spikes", &spikes)] {
            let want = console_scan(input, threads as usize);
            let Some(got) = run(&shader, GROUPS, input, n as u32, n as u32 + GROUPS) else { return };
            for (i, (&g, &w)) in got.iter().zip(&want).enumerate() {
                assert_eq!(g, w, "{threads} threads, {name} inputs: dword {i} (group {}, thread {})", i / threads as usize, i % threads as usize);
            }
        }
    }
    eprintln!("ran on the hardware device: every thread's prefix sum and every group's total, groups of 128, 256 and 512");
}

/// A value written in a loop that lanes leave at different iterations is no longer one value
/// once they have left: here lane l leaves after 1 + l / 16 iterations holding that count, and
/// `v_readfirstlane` after the loop must give the console's first lane's (lane 0: 1) to every
/// lane, the upper host wave too, whose own first lane (32) holds 3. Without following the
/// value out of the loop ([`lower::uniform_at`]), each host wave read its own first lane.
#[test]
fn a_first_lane_read_after_lanes_left_a_loop_at_different_iterations_is_the_consoles() {
    let mut w: Vec<u32> = vec![
        0xBE86_0304, // s_mov_b32 s6, s4
        0xBE87_0380, // s_mov_b32 s7, 0
        0xF408_0303,
        0xFA00_0020, // s_load_dwordx4 s[12:15], s[6:7], 0x20
        S_WAITCNT_LGKM,
        0xD765_0007,
        0x0001_00C1, // v_mbcnt_lo_u32_b32 v7, -1, 0
        0xD766_0007,
        0x0002_0EC1, // v_mbcnt_hi_u32_b32 v7, -1, v7
        0x2C0E_0E84, // v_lshrrev_b32 v7, 4, v7
        0x4A0E_0E81, // v_add_nc_u32 v7, 1, v7 (iterations: 1 + lane / 16)
        0xBE96_047E, // s_mov_b64 s[22:23], exec
        0xBE98_047E, // s_mov_b64 s[24:25], exec
        0xBE92_0380, // s_mov_b32 s18, 0
    ];
    let to_head = w.len();
    w.push(0); // s_branch head
    let latch = w.len();
    w.push(0x87FE_1810); // s_and_b64 exec, s[16:17], s[24:25]
    let head = w.len();
    w.extend_from_slice(&[
        0x8112_8112, // s_add_i32 s18, s18, 1
        0x7E10_0212, // v_mov_b32 v8, s18
        0xBE90_047E, // s_mov_b64 s[16:17], exec
        0x7DA4_0E12, // v_cmpx_eq_u32 exec, s18, v7
        0x8A98_7E18, // s_andn2_b64 s[24:25], s[24:25], exec
    ]);
    let back = w.len();
    w.push(0); // s_cbranch_scc1 latch
    w.extend_from_slice(&[
        0xBEFE_0416, // s_mov_b64 exec, s[22:23]
        0x7E22_0508, // v_readfirstlane_b32 s17, v8
        0x7E0C_0211, // v_mov_b32 v6, s17
        0x3402_0082, // v_lshlrev_b32 v1, 2, v0
        0xE070_1000,
        0x8003_0601, // buffer_store_dword v6, v1, s[12:15], 0 offen
        S_ENDPGM,
    ]);
    w[to_head] = branch(0xBF82_0000, to_head, head);
    w[back] = branch(0xBF85_0000, back, latch);
    let native = native(&w, 64);
    let (shader, wave) = lowered(&native).expect("lower");
    assert_eq!(wave, Some(32));
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(got) = run(&shader, 1, &[0], 0, 64) else { return };
    assert_eq!(got, vec![1u32; 64], "lane 0's count in every lane");
    eprintln!("ran on the hardware device: lane 0's count in all 64 lanes");
}
