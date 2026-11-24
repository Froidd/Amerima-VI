//! A console wave64 compute program on a host of 32-lane waves with each host wave as a wave
//! of its own (`lower::with_local_waves`), in the shapes [`lower::wave_local`] takes to be
//! exact: hand-assembled programs of one console wave (64 threads) run on the host GPU in
//! two waves of 32, every console thread's result checked, with inputs for which a half-wave
//! on its own would give something else.

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
/// Operand codes: VGPR n, the constant k (0..=64), -1, EXEC's halves, VCC.
const fn v(n: u32) -> u32 {
    256 + n
}
const fn k(n: u32) -> u32 {
    128 + n
}
const ONES: u32 = 193;
const EXEC_LO: u32 = 126;
const EXEC_HI: u32 = 127;

/// VOP2 `op vdst, src0, vsrc1`.
const fn vop2(op: u32, vdst: u32, src0: u32, vsrc1: u32) -> u32 {
    op << 25 | vdst << 17 | vsrc1 << 9 | src0
}
/// VOP1 `op dst, src0` (`dst` an SGPR for `v_readfirstlane_b32`).
const fn vop1(op: u32, dst: u32, src0: u32) -> u32 {
    0x7E00_0000 | dst << 17 | op << 9 | src0
}
/// VOPC `op vcc (or exec), src0, vsrc1`.
const fn vopc(op: u32, src0: u32, vsrc1: u32) -> u32 {
    0x7C00_0000 | op << 17 | vsrc1 << 9 | src0
}
/// VOP3 `op vdst, src0, src1, src2`.
const fn vop3(op: u32, vdst: u32, src0: u32, src1: u32, src2: u32) -> [u32; 2] {
    [0xD400_0000 | op << 16 | vdst, src0 | src1 << 9 | src2 << 18]
}
/// SOP1 `op sdst, src`.
const fn sop1(op: u32, sdst: u32, src: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | op << 8 | src
}
/// MUBUF on the UAV in s[8:11]: `flags` are glc (bit 14), idxen (13) and offen (12).
const fn mubuf(op: u32, flags: u32, vdata: u32, vaddr: u32) -> [u32; 2] {
    [0x38 << 26 | op << 18 | flags, 0x80 << 24 | 2 << 16 | vdata << 8 | vaddr]
}
/// DS `op vdst, vaddr, vdata` at byte offset 0.
const fn ds(op: u32, vdst: u32, vaddr: u32, vdata: u32) -> [u32; 2] {
    [0x36 << 26 | op << 18, vdst << 24 | vdata << 8 | vaddr]
}

const V_MUL_U32_U24: u32 = 11;
const V_LSHLREV_B32: u32 = 26;
const V_LSHRREV_B32: u32 = 22;
const V_AND_B32: u32 = 27;
const V_ADD_NC_U32: u32 = 37;
const V_MOV_B32: u32 = 1;
const V_READFIRSTLANE_B32: u32 = 2;
const V_CMP_EQ_U32: u32 = 0xC2;
const V_CMP_NE_U32: u32 = 0xC5;
const V_CMPX_EQ_I32: u32 = 0x92;
const V_CMPX_EQ_U32: u32 = 0xD2;
const V_MBCNT_LO: u32 = 0x365;
const V_MBCNT_HI: u32 = 0x366;
const V_MAD_U32_U24: u32 = 0x143;
const S_MOV_B64: u32 = 4;
const S_BCNT1_I32_B64: u32 = 0x10;
const S_FF1_I32_B64: u32 = 0x14;
const S_AND_SAVEEXEC_B64: u32 = 0x24;
const BUFFER_STORE_DWORD: u32 = 0x1C;
const BUFFER_ATOMIC_ADD: u32 = 0x32;
const GLC: u32 = 1 << 14;
const OFFEN: u32 = 1 << 12;
const DS_OR_B32: u32 = 0x0A;
const DS_WRITE_B32: u32 = 0x0D;
const DS_READ_B32: u32 = 0x36;
const VCC: u32 = 106;
const EXEC: u32 = 126;

/// A wave64 compute program of 64 threads (one console wave; the thread index in v0) with 4
/// root constants in s0..s3, a raw UAV's descriptor in s[8:11] and `lds_granules` × 512
/// bytes of group memory, then `body`.
fn native(body: &[u32], lds_granules: u32) -> NativeProgram {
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
            rsrc2: 5 << 1 | lds_granules << 15, // 5 user SGPRs: s0..s4
            threads: [64, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `native` for a host of 32-lane waves, each host wave on its own; the program must be one
/// [`lower::wave_local`] takes (the form is exact) and must come out for waves of 32.
fn lowered(native: &NativeProgram, p: &ir::Program) -> HostShader {
    let st = structure::structure(p).expect("structure");
    if let Err((offset, why)) = lower::wave_local(p, &st) {
        panic!("not taken as exact with each host wave on its own: {why} at {offset:#x}");
    }
    let res = resource::track(p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(p, native).expect("io::raise");
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let lowered = lower::with_local_waves(|| {
        lower::lower(&lower::Parts {
            native,
            p,
            st: &st,
            io: &io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        })
    });
    lower::TEST_HOST_WAVE.set(was);
    let lowered = lowered.expect("lower");
    assert_eq!(lowered.wave_size, Some(32), "two host waves of 32");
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
    shader
}

/// Runs `shader` over one thread group with the root constant `s1` and gives the UAV's
/// `dwords`; None (and a line) without a hardware device that takes waves of 32.
fn on_the_card(shader: &HostShader, s1: u32, dwords: u32) -> Option<Vec<u32>> {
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
        if let (RootType::Constants, 0, 1) = (u.root, u.slot, u.dword) {
            ud[u.index as usize] = s1;
        }
    }
    let out = host
        .dispatch(
            &root,
            &pso,
            &Dispatch {
                roots: vec![(0, Root::Constants(ud))],
                views: &[View::RawUav(dwords)],
                samplers: &[],
                groups: [1, 1, 1],
            },
        )
        .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
    Some(out[0].clone())
}

/// The allocation idiom with slots of three dwords: the threads whose index has a bit of s1
/// count themselves, the wave's first lane reserves three dwords for each with an atomic add
/// on dword 0, and each takes `base + 3 * (threads counted below it)` with one
/// `v_mad_u32_u24`, where it stores its index + 1. The register that held the count below is
/// then written again under the same condition and stored from (a plain value in the lanes
/// that store it).
/// Two host waves reserve one after the other; every thread still gets three dwords of its
/// own and the counter ends where the console's does.
#[test]
fn slots_of_several_dwords_are_reserved_by_each_host_wave() {
    let mut words = vec![
        vop2(V_AND_B32, 6, 1, 0),             // v_and_b32 v6, s1, v0
        vopc(V_CMP_NE_U32, k(0), 6),          // v_cmp_ne_u32 vcc, 0, v6
        sop1(S_AND_SAVEEXEC_B64, 12, VCC),    // s_and_saveexec_b64 s[12:13], vcc
        vop1(V_MOV_B32, 1, k(3)),             // v_mov_b32 v1, 3
        sop1(S_MOV_B64, 6, EXEC),             // s_mov_b64 s[6:7], exec
        sop1(S_MOV_B64, 4, EXEC),             // s_mov_b64 s[4:5], exec
        sop1(S_FF1_I32_B64, 14, EXEC),        // s_ff1_i32_b64 s14, exec
    ];
    words.extend(vop3(V_MBCNT_LO, 4, ONES, k(0), 0)); // v_mbcnt_lo_u32_b32 v4, -1, 0
    words.extend(vop3(V_MBCNT_HI, 4, ONES, v(4), 0)); // v_mbcnt_hi_u32_b32 v4, -1, v4
    words.extend([
        vopc(V_CMPX_EQ_I32, 14, 4),           // v_cmpx_eq_i32 exec, s14, v4
        sop1(S_BCNT1_I32_B64, 6, 6),          // s_bcnt1_i32_b64 s6, s[6:7]
        vop2(V_MUL_U32_U24, 2, 6, 1),         // v_mul_u32_u24 v2, s6, v1
    ]);
    words.extend(mubuf(BUFFER_ATOMIC_ADD, GLC, 2, 0)); // buffer_atomic_add v2, off, s[8:11], 0 glc
    words.push(sop1(S_MOV_B64, EXEC, 4)); // s_mov_b64 exec, s[4:5]
    words.extend(vop3(V_MBCNT_LO, 7, EXEC_LO, k(0), 0)); // v_mbcnt_lo_u32_b32 v7, exec_lo, 0
    words.push(vop1(V_READFIRSTLANE_B32, 15, v(2))); // v_readfirstlane_b32 s15, v2
    words.extend(vop3(V_MBCNT_HI, 7, EXEC_HI, v(7), 0)); // v_mbcnt_hi_u32_b32 v7, exec_hi, v7
    words.extend(vop3(V_MAD_U32_U24, 4, v(7), v(1), 15)); // v_mad_u32_u24 v4, v7, v1, s15
    words.extend([
        vop2(V_ADD_NC_U32, 5, k(1), 4),       // v_add_nc_u32 v5, 1, v4
        vop2(V_LSHLREV_B32, 5, k(2), 5),      // v_lshlrev_b32 v5, 2, v5
        vop2(V_ADD_NC_U32, 7, k(1), 0),       // v_add_nc_u32 v7, 1, v0
    ]);
    words.extend(mubuf(BUFFER_STORE_DWORD, OFFEN, 7, 5)); // buffer_store_dword v7, v5, s[8:11], 0 offen
    words.push(sop1(S_MOV_B64, EXEC, 12)); // s_mov_b64 exec, s[12:13]
    let native = native(&words, 0);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let names: Vec<&str> = p.blocks.iter().flat_map(|b| &b.insts).map(|i| i.name()).collect();
    for name in ["v_mad_u32_u24", "buffer_atomic_add", "s_ff1_i32_b64", "v_mbcnt_hi_u32_b32", "v_cmpx_eq_i32"] {
        assert!(names.contains(&name), "{name} in {names:?}");
    }
    let shader = lowered(&native, &p);
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // (the last: counted threads in the upper half only; the first: every other thread)
    for s1 in [1u32, 0x3F, 0x24, 0x10, 0x20, 0x21] {
        let Some(out) = on_the_card(&shader, s1, 256) else { return };
        let counted: Vec<u32> = (0..64).filter(|t| t & s1 != 0).collect();
        let n = counted.len();
        assert_eq!(out[0], 3 * n as u32, "s1 = {s1:#x}: the counter");
        // slot i is dwords 1 + 3i .. 4 + 3i; its first dword holds its thread's index + 1
        let mut got: Vec<u32> = (0..n).map(|i| out[1 + 3 * i]).collect();
        got.sort_unstable();
        let want: Vec<u32> = counted.iter().map(|t| t + 1).collect();
        assert_eq!(got, want, "s1 = {s1:#x}: one slot for each counted thread");
        for (d, &x) in out.iter().enumerate().skip(1) {
            let first_of_slot = (d - 1) % 3 == 0 && (d - 1) / 3 < n;
            assert!(first_of_slot || x == 0, "s1 = {s1:#x}: dword {d} holds {x:#x}");
        }
    }
    eprintln!("ran on the hardware device: three dwords for every counted thread, from either host wave");
}

/// The OR of a console wave put into group memory by the lane whose number is 0, and read
/// back by every thread: `if (WaveGetLaneIndex() == 0) shared |= WaveActiveBitOr(bits)`.
/// Thread t gives bit t / 2 where s1 has it, so the upper half's bits are 16..31 and the
/// lower half's 0..15: lane 0 alone, with its own host wave's OR, would leave the upper
/// half's out. Each host wave's lane of that number (console lanes 0 and 32) puts in its
/// half's OR, behind the barrier that orders the two waves' LDS accesses, and every thread
/// reads the wave's.
#[test]
fn a_wave_or_put_into_group_memory_by_lane_0_is_the_whole_waves() {
    let mut words = vec![
        // thread 0 clears the dword
        vopc(V_CMP_EQ_U32, k(0), 0),          // v_cmp_eq_u32 vcc, 0, v0
        sop1(S_AND_SAVEEXEC_B64, 12, VCC),    // s_and_saveexec_b64 s[12:13], vcc
        vop1(V_MOV_B32, 5, k(0)),             // v_mov_b32 v5, 0
    ];
    words.extend(ds(DS_WRITE_B32, 0, 5, 5)); // ds_write_b32 v5, v5
    words.extend([
        sop1(S_MOV_B64, EXEC, 12),            // s_mov_b64 exec, s[12:13]
        vop2(V_LSHRREV_B32, 6, k(1), 0),      // v_lshrrev_b32 v6, 1, v0
        vop1(V_MOV_B32, 5, k(1)),             // v_mov_b32 v5, 1
        vop2(V_LSHLREV_B32, 7, v(6), 5),      // v_lshlrev_b32 v7, v6, v5
        vop2(V_AND_B32, 7, 1, 7),             // v_and_b32 v7, s1, v7
    ]);
    words.extend_from_slice(&super::wave::WAVE_OR_V7_TO_S7);
    words.extend(vop3(V_MBCNT_LO, 21, ONES, k(0), 0)); // v_mbcnt_lo_u32_b32 v21, -1, 0
    words.push(sop1(S_MOV_B64, 12, EXEC)); // s_mov_b64 s[12:13], exec
    words.extend(vop3(V_MBCNT_HI, 21, ONES, v(21), 0)); // v_mbcnt_hi_u32_b32 v21, -1, v21
    words.extend([
        vopc(V_CMPX_EQ_U32, k(0), 21),        // v_cmpx_eq_u32 exec, 0, v21
        vop1(V_MOV_B32, 21, k(0)),            // v_mov_b32 v21, 0
        vop1(V_MOV_B32, 22, 7),               // v_mov_b32 v22, s7
    ]);
    words.extend(ds(DS_OR_B32, 0, 21, 22)); // ds_or_b32 v21, v22
    words.extend([
        sop1(S_MOV_B64, EXEC, 12),            // s_mov_b64 exec, s[12:13]
        vop1(V_MOV_B32, 21, k(0)),            // v_mov_b32 v21, 0
    ]);
    words.extend(ds(DS_READ_B32, 22, 21, 0)); // ds_read_b32 v22, v21
    words.push(vop2(V_LSHLREV_B32, 23, k(2), 0)); // v_lshlrev_b32 v23, 2, v0
    words.extend(mubuf(BUFFER_STORE_DWORD, OFFEN, 22, 23)); // buffer_store_dword v22, v23, s[8:11], 0 offen
    let native = native(&words, 1);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let names: Vec<&str> = p.blocks.iter().flat_map(|b| &b.insts).map(|i| i.name()).collect();
    for name in ["ds_or_b32", "ds_write_b32", "ds_read_b32", "v_cmpx_eq_u32", "v_readlane_b32"] {
        assert!(names.contains(&name), "{name} in {names:?}");
    }
    let st = structure::structure(&p).expect("structure");
    assert_eq!(lower::wave_local(&p, &st).map(|masks| masks.len()), Ok(1), "one test for a lane's number");
    let shader = lowered(&native, &p);
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for s1 in [u32::MAX, 0xFFFF_0000, 0x0000_FFFF, 0x8001_0100, 0x0100_0000, 0] {
        let Some(out) = on_the_card(&shader, s1, 64) else { return };
        for (t, &x) in out.iter().enumerate() {
            assert_eq!(x, s1, "s1 = {s1:#x}: thread {t} read {x:#x}");
        }
    }
    eprintln!("ran on the hardware device: every thread reads the OR of both halves");
}

/// What the form is not taken as exact for: the same lane doing anything else (a plain
/// store, which two lanes of the host would do where the console has one), and its test
/// under another condition (one host wave could have the lane there and the other not).
#[test]
fn a_lane_picked_by_its_number_may_only_put_its_waves_result_into_group_memory() {
    let picked = |inside: &[u32], under_s1: bool| {
        let mut words = vec![
            vop1(V_MOV_B32, 5, k(1)),         // v_mov_b32 v5, 1
            vop2(V_LSHLREV_B32, 7, v(0), 5),  // v_lshlrev_b32 v7, v0, v5
        ];
        words.extend_from_slice(&super::wave::WAVE_OR_V7_TO_S7);
        if under_s1 {
            words.extend([
                vop2(V_AND_B32, 6, 1, 0),          // v_and_b32 v6, s1, v0
                vopc(V_CMP_NE_U32, k(0), 6),       // v_cmp_ne_u32 vcc, 0, v6
                sop1(S_AND_SAVEEXEC_B64, 14, VCC), // s_and_saveexec_b64 s[14:15], vcc
            ]);
        }
        words.extend(vop3(V_MBCNT_LO, 21, ONES, k(0), 0));
        words.push(sop1(S_MOV_B64, 12, EXEC));
        words.extend(vop3(V_MBCNT_HI, 21, ONES, v(21), 0));
        words.extend([
            vopc(V_CMPX_EQ_U32, k(0), 21),    // v_cmpx_eq_u32 exec, 0, v21
            vop1(V_MOV_B32, 21, k(0)),        // v_mov_b32 v21, 0
            vop1(V_MOV_B32, 22, 7),           // v_mov_b32 v22, s7
        ]);
        words.extend_from_slice(inside);
        words.push(sop1(S_MOV_B64, EXEC, 12)); // s_mov_b64 exec, s[12:13]
        let native = native(&words, 1);
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        lower::wave_local(&p, &st).map(|masks| masks.len()).map_err(|e| e.1)
    };
    assert_eq!(picked(&ds(DS_OR_B32, 0, 21, 22), false), Ok(1));
    assert_eq!(
        picked(&mubuf(BUFFER_STORE_DWORD, 0, 21, 0), false),
        Err("a lane picked by its number doing more than putting its wave's result into group memory")
    );
    assert_eq!(
        picked(&ds(DS_OR_B32, 0, 21, 22), true),
        Err("a lane picked by its number where not every lane is sure to run")
    );
}
