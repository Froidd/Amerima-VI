//! Relabelled threads in groups of several rows (`lower/lane_order.rs`, after upstream
//! VIctory pull request #2126): a console wave32 compute program that reads its lane
//! (`v_mbcnt`) stores lane + 1 at its own flat id, in group shapes whose host waves NVIDIA
//! fills with 16 x 2 tiles (measured there on an RTX 5070 Ti) and shapes it fills in rows.
//! Every id must be stored once, with the console lane of that id (id mod 32). Lowered for a
//! host of 32-lane waves, validated by `dxil.dll` when present, run on the host GPU when there
//! is one; without the ticket the run says which shapes lose ids on this card.

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

/// Thread (x, y) of an `x`-wide group stores lane + 1 at dword y * x + x: the raw UAV at table
/// index 0 (table in s4).
fn program(width: u32) -> Vec<u32> {
    vec![
        0xBE86_0304, // s_mov_b32 s6, s4
        0xBE87_0380, // s_mov_b32 s7, 0
        0xF408_0203,
        0xFA00_0000, // s_load_dwordx4 s[8:11], s[6:7], 0
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0xD765_0005,
        0x0001_00C1, // v_mbcnt_lo_u32_b32 v5, -1, 0 (the console lane)
        0x1606_02FF,
        width, // v_mul_u32_u24 v3, width, v1
        0x4A06_0103, // v_add_nc_u32 v3, v3, v0
        0x3406_0682, // v_lshlrev_b32 v3, 2, v3
        0x4A08_0A81, // v_add_nc_u32 v4, 1, v5
        0xE070_1000,
        0x8002_0403, // buffer_store_dword v4, v3, s[8:11], 0 offen
        0xBF81_0000, // s_endpgm
    ]
}

/// A console wave32 compute program of a `[x, y, 1]` group: 4 root constants in s0..s3, a
/// descriptor table in s4 holding a raw UAV, thread ids x and y in v0 and v1.
fn native(words: &[u32], [x, y]: [u32; 2]) -> NativeProgram {
    NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
        layout: vec![
            RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 4, base_register: 0, user_data: 0, slot: 0 },
            RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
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
            // 5 user SGPRs (s0..s4), thread ids x and y
            rsrc2: 5 << 1 | 1 << 11,
            threads: [x, y, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

fn lowered(native: &NativeProgram) -> HostShader {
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
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    shader
}

/// The ids of a `[x, y]` group whose dword is not the console lane + 1, run with the ticket on
/// or off; None without a device that takes the program.
fn wrong_ids(host: &Host, [x, y]: [u32; 2], ticket: bool) -> Option<Vec<u32>> {
    lower::lane_order::TEST_TICKET.set(Some(ticket));
    let shader = lowered(&native(&program(x), [x, y]));
    lower::lane_order::TEST_TICKET.set(None);
    let (root, pso) = match host.compute_pipeline(&shader) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("the device does not take the program: {e}; not run");
            return None;
        }
    };
    let ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    let out = host
        .dispatch(&root, &pso, &Dispatch { roots: vec![(0, Root::Constants(ud))], views: &[View::RawUav(x * y)], samplers: &[], groups: [1, 1, 1] })
        .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
    Some((0..x * y).filter(|&id| out[0][id as usize] != id % 32 + 1).collect())
}

#[test]
fn relabelled_threads_each_get_their_own_id() {
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // (the program lowers and validates whatever the device)
    lowered(&native(&program(32), [32, 2]));
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; skipped");
        return;
    };
    let shapes = [[64, 1], [8, 8], [16, 16], [32, 2], [32, 8], [64, 4], [24, 8], [12, 12], [10, 10]];
    for shape in shapes {
        if let Some(before) = wrong_ids(&host, shape, false) {
            eprintln!("{shape:?} without the ticket: {} of {} ids wrong", before.len(), shape[0] * shape[1]);
        }
        if let Some(wrong) = wrong_ids(&host, shape, true) {
            assert!(wrong.is_empty(), "{shape:?}: {} ids wrong, first {:?}", wrong.len(), &wrong[..wrong.len().min(8)]);
        }
    }
    eprintln!("ran on the hardware device");
}
