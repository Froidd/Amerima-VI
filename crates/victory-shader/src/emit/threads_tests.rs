//! Dispatches counted in threads (`lower/threads.rs`): compute programs with a spilled
//! user-data table, as the ray-tracing structure builder's are, dispatched as three groups of
//! 64 threads with a thread count that does not fill the last group. Every thread the console
//! runs stores what it saw at its own place of a raw UAV; the threads past the count must store
//! nothing. Each program is lowered for a host of 32-lane waves, validated by `dxil.dll` when
//! present, and run on the host GPU when there is one.
//!
//! - `exec_count`: each thread stores its wave's EXEC count (`s_bcnt1`, a lane mask read as
//!   data). No barrier: the threads past the count leave at the start.
//! - `group_count`: thread 0 clears an LDS dword, every thread adds 1 to it between two
//!   `s_barrier`s, then stores the group's count and its wave's EXEC count. The threads past
//!   the count stay for the barriers, without effect.
//!
//! Both as console wave32 and wave64 programs; a console wave64 program is two host waves of 32
//! that exchange their halves' ballots.

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, USER_DISPATCH_THREADS, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
const S_WAITCNT_LGKM: u32 = 0xBF8C_C07F;
const S_BARRIER: u32 = 0xBF8A_0000;
const GROUP: u32 = 64;
const GROUPS: u32 = 3;

/// The prologue every program here starts with: the descriptor table's offset from the spilled
/// table (`s[0:1]`, user-data index 16) into s4, the raw UAV's descriptor into s[8:11], and the
/// thread's global index x 4 << `shift` bytes in v1 (the group id x arrives in s2).
fn prologue(shift: u32) -> Vec<u32> {
    vec![
        0x870D_FF01,
        0x0000_00FF, // s_and_b32 s13, s1, 0xff
        0xBE8C_0300, // s_mov_b32 s12, s0
        0x3D << 26 | 4 << 6 | 6,
        125 << 25, // s_load_dword s4, s[12:13], 0
        0xBE85_0380, // s_mov_b32 s5, 0
        S_WAITCNT_LGKM,
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25, // s_load_dwordx4 s[8:11], s[4:5], 0
        S_WAITCNT_LGKM,
        0x8F07_8602, // s_lshl_b32 s7, s2, 6 (the group's first thread)
        0xD747_0001,
        0x0200_0007 | 0x100 << 9 | (0x80 + shift) << 18, // v_add_lshl_u32 v1, s7, v0, shift
    ]
}

/// s6 = this wave's EXEC count.
fn exec_count_into_s6(wave64: bool) -> u32 {
    if wave64 {
        0xBE86_107E // s_bcnt1_i32_b64 s6, exec
    } else {
        0xBE86_0F7E // s_bcnt1_i32_b32 s6, exec_lo
    }
}

/// Each thread stores its wave's EXEC count at dword `global`.
fn exec_count(wave64: bool) -> Vec<u32> {
    let mut w = prologue(2);
    w.extend_from_slice(&[
        exec_count_into_s6(wave64),
        0x7E04_0206, // v_mov_b32 v2, s6
        0xE070_1000,
        0x8002_0201, // buffer_store_dword v2, v1, s[8:11], 0 offen
        S_ENDPGM,
    ]);
    w
}

/// Thread 0 clears LDS dword 0; after a barrier every thread adds 1 to it; after another each
/// stores (the group's count, its wave's EXEC count) at dwords 2 global, 2 global + 1.
fn group_count(wave64: bool) -> Vec<u32> {
    let mut w = prologue(3);
    let (saveexec, restore) = if wave64 {
        (0xBE8E_246A, 0xBEFE_040E) // s_and_saveexec_b64 s[14:15], vcc; s_mov_b64 exec, s[14:15]
    } else {
        (0xBE8E_3C6A, 0xBEFE_030E) // s_and_saveexec_b32 s14, vcc_lo; s_mov_b32 exec_lo, s14
    };
    w.extend_from_slice(&[
        0x7E06_0280, // v_mov_b32 v3, 0
        0x7E08_0281, // v_mov_b32 v4, 1
        0x7D84_0080, // v_cmp_eq_u32 vcc, 0, v0
        saveexec,
        0xD834_0000,
        0x0000_0303, // ds_write_b32 v3, v3
        restore,
        S_WAITCNT_LGKM,
        S_BARRIER,
        0xD800_0000,
        0x0000_0403, // ds_add_u32 v3, v4
        S_WAITCNT_LGKM,
        S_BARRIER,
        0xD8D8_0000,
        0x0500_0003, // ds_read_b32 v5, v3
        S_WAITCNT_LGKM,
        exec_count_into_s6(wave64),
        0x7E0C_0206, // v_mov_b32 v6, s6
        0x38 << 26 | 0x1D << 18 | 1 << 12,
        0x80 << 24 | 2 << 16 | 5 << 8 | 1, // buffer_store_dwordx2 v[5:6], v1, s[8:11], 0 offen
        S_ENDPGM,
    ]);
    w
}

/// A compute program of 64 threads in x whose root parameters sit in a spilled table (s[0:1]):
/// a descriptor table at user-data index 16 holding a raw UAV; the group id x in s2, 512 bytes
/// of LDS.
fn native(words: &[u32], wave64: bool) -> NativeProgram {
    NativeProgram {
        stage: HwStage::Cs,
        wave64,
        vgprs: 16,
        layout: vec![RootParam {
            root: RootType::Table,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 16,
            slot: 0,
        }],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 16,
            slot: 0,
        }],
        io: StageIo::Cs(ComputeIo {
            // 2 user SGPRs (the table's address), the group id x, 512 bytes of LDS
            rsrc2: 2 << 1 | 1 << 7 | 1 << 15,
            threads: [GROUP, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `native` lowered for a host of 32-lane waves.
fn lowered(native: &NativeProgram) -> HostShader {
    assert!(crate::spill::is_spilled(native));
    let p = crate::spill::build(native).expect("spill::build");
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
    let lowered = lowered.expect("lower");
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
    let counts = shader.user_data.iter().filter(|u| u.root == RootType::Other(USER_DISPATCH_THREADS)).count();
    assert_eq!(counts, 1, "one thread count, for x");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation");
    }
    shader
}

/// Runs `shader` on three groups with `count` threads (0: every thread) and returns the UAV
/// of `dwords` dwords; `None` without a GPU.
fn run(host: &Host, shader: &HostShader, count: u32, dwords: u32) -> Option<Vec<u32>> {
    let Ok((root, pso)) = host.compute_pipeline(shader) else {
        eprintln!("the device refuses the pipeline: not run");
        return None;
    };
    let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    for u in &shader.user_data {
        if u.root == RootType::Other(USER_DISPATCH_THREADS) {
            ud[u.index as usize] = count;
        }
    }
    let out = host
        .dispatch(
            &root,
            &pso,
            &Dispatch { roots: vec![(0, Root::Constants(ud))], views: &[View::RawUav(dwords)], samplers: &[], groups: [GROUPS, 1, 1] },
        )
        .expect("dispatch");
    Some(out.into_iter().next().expect("the UAV"))
}

/// The console's EXEC count of thread `t`'s wave with `count` threads (0: all).
fn exec_of(t: u32, count: u32, wave: u32) -> u32 {
    let count = if count == 0 { GROUP * GROUPS } else { count };
    let first = t / wave * wave;
    count.saturating_sub(first).min(wave)
}

#[test]
fn a_dispatch_counted_in_threads_runs_exactly_those_threads() {
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let host = Host::new(false).ok();
    for wave64 in [false, true] {
        let wave = if wave64 { 64 } else { 32 };
        let leaves = lowered(&native(&exec_count(wave64), wave64));
        let stays = lowered(&native(&group_count(wave64), wave64));
        let Some(host) = host.as_ref() else { continue };
        for count in [150u32, 129, 1, 64, 0] {
            let all = if count == 0 { GROUP * GROUPS } else { count };
            if let Some(out) = run(host, &leaves, count, GROUP * GROUPS) {
                for t in 0..GROUP * GROUPS {
                    let want = if t < all { exec_of(t, count, wave) } else { 0 };
                    assert_eq!(out[t as usize], want, "wave{wave}, no barrier, {count} threads: thread {t}");
                }
            }
            if let Some(out) = run(host, &stays, count, 2 * GROUP * GROUPS) {
                for t in 0..GROUP * GROUPS {
                    let group = (all.saturating_sub(t / GROUP * GROUP)).min(GROUP);
                    let want = if t < all { [group, exec_of(t, count, wave)] } else { [0, 0] };
                    let got = [out[2 * t as usize], out[2 * t as usize + 1]];
                    assert_eq!(got, want, "wave{wave}, barriers, {count} threads: thread {t}");
                }
            }
        }
        eprintln!("ran on the hardware device: console wave{wave}, counts 150, 129, 1, 64 and all exact");
    }
}
