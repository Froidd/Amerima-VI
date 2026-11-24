//! End-to-end tests of loops the console closes with a wave-wide VCC test
//! (`s_cbranch_vccz`): a synthetic GFX10 compute program lowered to DXIL,
//! validated, and run on the hardware adapter and WARP. The console leaves
//! such a loop in every lane at once, when any active lane's bit is set.

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

/// 32 lanes count in v1 until v1 equals v3: 3 in every lane but lane 31,
/// whose v3 is 1,000,000. The loop closes with `s_cbranch_vccz`, then each
/// lane stores v1 to dword `lane` of the UAV at table entry 0 (s4).
const PROGRAM: &[u32] = &[
    0xBE85_0380, // s_mov_b32 s5, 0
    0xF408_0202,
    0xFA00_0000, // s_load_dwordx4 s[8:11], s[4:5], 0x0
    0x7E02_0280, // v_mov_b32 v1, 0
    0x7E06_0283, // v_mov_b32 v3, 3
    0x7E08_02FF,
    0x000F_4240, // v_mov_b32 v4, 1000000
    0x7D84_009F, // v_cmp_eq_u32 vcc, 31, v0
    0x0206_0903, // v_cndmask_b32 v3, v3, v4, vcc
    0x4A02_0281, // loop: v_add_nc_u32 v1, 1, v1
    0x7D84_0701, // v_cmp_eq_u32 vcc, v1, v3
    0xBF86_FFFD, // s_cbranch_vccz loop
    0x340A_0082, // v_lshlrev_b32 v5, 2, v0
    0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
    0xE070_1000,
    0x8002_0105, // buffer_store_dword v1, v5, s[8:11], 0 offen
    0xBF81_0000, // s_endpgm
];

fn build() -> HostShader {
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
        layout: vec![RootParam {
            root: RootType::Table,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 4,
            slot: 0,
        }],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 0,
        }],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1,
            threads: [32, 1, 1],
        }),
        code: PROGRAM.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("track");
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
        target: super::Target::ANY,
        console_cf: false,
        per_lane_only: true,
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
        address_map: lowered.address_map,
        descriptor_words: lowered.descriptor_words,
        group_waves: lowered.group_waves,
    };
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut shader.dxil.clone())
            .expect("DXIL validation failed");
    } else {
        eprintln!("no dxil.dll; validation skipped");
    }
    shader
}

#[test]
fn a_vccz_loop_leaves_in_every_lane_once_any_lane_is_done() {
    let shader = build();
    let views = [View::RawUav(32)];
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let host = match Host::new(warp) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("no SM 6.6 {label} device ({e}); skipped");
                continue;
            }
        };
        let (root, pso) = host
            .compute_pipeline(&shader)
            .unwrap_or_else(|e| panic!("{label}: compute_pipeline failed: {e}"));
        let ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        let words = host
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
            .unwrap_or_else(|e| panic!("{label}: dispatch failed: {e}"));
        // Every lane left after three iterations, lane 31 too, as on the
        // console: its own count never comes.
        assert_eq!(words[0], vec![3u32; 32], "{label}");
        ran += 1;
    }
    assert!(ran > 0, "neither hardware nor WARP SM 6.6 device available");
}
