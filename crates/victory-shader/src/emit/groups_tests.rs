//! The thread-group id in x from the first group of a dispatch part (`lower/groups.rs`): a
//! hand-written compute program that stores its group-id register is translated, validated
//! when `dxil.dll` is there and run on the host GPU when there is one, with three groups and
//! the host's dword at 0 and at 65,535 (after fxceless/victory-fork#834's test).

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, USER_GROUP_BASE, lower, validator};
use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use crate::{io, ir, resource, structure};

#[test]
fn the_group_id_in_x_starts_at_the_host_base() {
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let words: &[u32] = &[
        0x7E02_0205, // v_mov_b32 v1, s5 (the group id in x)
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0302,
        0xFA00_0000, // s_load_dwordx4 s[12:15], s[4:5], 0x0
        0x3610_028F, // v_and_b32 v8, 15, v1
        0x340E_1082, // v_lshlrev_b32 v7, 2, v8
        0xE070_1000,
        0x8003_0107, // buffer_store_dword v1, v7, s[12:15], 0 offen
        0xBF81_0000, // s_endpgm
    ];
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 9,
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
        // Five user SGPRs, then the group id in x (s5).
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1 | 1 << 7,
            threads: [1, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let res = resource::track(&p, &native.layout, native.stage, None).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let st = structure::structure(&p).expect("structure");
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
    .expect("lower");
    let base = l
        .user_data
        .iter()
        .find(|u| u.root == RootType::Other(USER_GROUP_BASE))
        .map(|u| u.index as usize)
        .expect("no user-data dword for the first group");
    let mut dxil = l.dxil;
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut dxil).expect("DXIL validation");
    }
    let Ok(host) = Host::new(false) else { return };
    let cs = HostShader {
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
    let Ok((root, pso)) = host.compute_pipeline(&cs) else {
        eprintln!("the device refuses the pipeline: not run");
        return;
    };
    // Three groups, with the first at 0 and at 65,535: each stores the id it
    // read at slot (id & 15).
    for (first, slots) in [(0u32, [0usize, 1, 2]), (65535, [15, 0, 1])] {
        let mut constants = vec![0u32; cs.user_data_dwords().max(base as u32 + 1) as usize];
        constants[base] = first;
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch { roots: vec![(0, Root::Constants(constants))], views: &[View::RawUav(64)], samplers: &[], groups: [3, 1, 1] },
            )
            .expect("dispatch");
        for (k, slot) in slots.into_iter().enumerate() {
            assert_eq!(out[0][slot], first + k as u32, "group {k} with the first at {first}: {:?}", &out[0][..16]);
        }
    }
    eprintln!("ran on the hardware device: group ids from the first at 0 and at 65,535");
}
