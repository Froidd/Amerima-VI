//! Write marks (`emit`, "Write marks"; from upstream's `memory_tests`): stores and
//! atomics through unordered buffer views of the heap set the bits of the 64 KiB title
//! pages they write, so the host compares only those pages after a submission. A compute
//! program is lowered with and without marks, validated by `dxil.dll` when present, and
//! run on the hardware adapter and WARP.

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, SLOT_VIEW_MARKS, SLOT_VIEW_WRITES, VIEW_MARK_NONE, lower, validator, with_view_marks};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
const BUFFER_STORE_DWORD: u32 = 0x1C;
const BUFFER_STORE_DWORDX4: u32 = 0x1E;
const BUFFER_ATOMIC_ADD: u32 = 0x32;

/// MUBUF `op vdata, off, s[srsrc:srsrc+3], 0 offset:byte_off`.
const fn mubuf(op: u32, vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
    [
        0x38 << 26 | op << 18 | (byte_off as u32 & 0xFFF),
        0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
    ]
}

/// One thread. The three descriptors of the table at s4 go to s[8:11], s[12:15] and
/// s[16:19]; v0..v3 take the root constant s0. Through view 0 a dword store at byte 0 and
/// a 16-byte store at byte 12; through view 1 a dword store at byte 4; through view 2 an
/// atomic add at byte 8.
fn program() -> NativeProgram {
    let mut words = vec![0xBE85_0380]; // s_mov_b32 s5, 0
    for (k, sdata) in [8u32, 12, 16].into_iter().enumerate() {
        // s_load_dwordx4 s[sdata:sdata+3], s[4:5], 32 k
        words.extend([0x3D << 26 | 0x02 << 18 | sdata << 6 | 2, 125 << 25 | 32 * k as u32]);
    }
    words.push(0xBF8C_C07F); // s_waitcnt lgkmcnt(0)
    for k in 0..4u32 {
        words.push(0x7E00_0200 | k << 17); // v_mov_b32 vk, s0
    }
    words.extend(mubuf(BUFFER_STORE_DWORD, 0, 8, 0));
    words.extend(mubuf(BUFFER_STORE_DWORDX4, 0, 8, 12));
    words.extend(mubuf(BUFFER_STORE_DWORD, 0, 12, 4));
    words.extend(mubuf(BUFFER_ATOMIC_ADD, 0, 16, 8));
    words.push(S_ENDPGM);
    let param = |root, user_data, sgprs, slot| RootParam {
        root,
        table_offset_dwords: 0,
        sgprs,
        base_register: 0,
        user_data,
        slot,
    };
    let uav = |k: u32| UsedResource {
        kind: ResourceType::Uav,
        root: RootType::Table,
        table_offset_dwords: 8 * k,
        lower_bound: k,
        stride: 0,
        dwords: 4,
        user_data: 4,
        slot: 1,
    };
    NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
        layout: vec![param(RootType::Constants, 0, 4, 0), param(RootType::Table, 4, 1, 1)],
        used: (0..3).map(uav).collect(),
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1, // 5 user SGPRs: s0..s4
            threads: [1, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

fn lowered(native: &NativeProgram) -> Result<HostShader, ShaderError> {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res =
        resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, native).expect("io::raise");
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
    })?;
    Ok(HostShader {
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
    })
}

/// Without [`with_view_marks`] nothing is marked and nothing more is bound.
#[test]
fn writes_through_views_are_not_marked_without_the_switch() {
    let shader = lowered(&program()).expect("lower");
    assert!(shader.root_srvs.is_empty() && shader.root_uavs.is_empty(), "{:?} {:?}", shader.root_srvs, shader.root_uavs);
}

/// View 0's mark entry has base bit 100 and its first byte 16 bytes before a 64 KiB page
/// ends, so the 16-byte store crosses into the next page; view 1's is unmarked
/// (`VIEW_MARK_NONE`); view 2's has base bit 200. The stores land, and exactly bits 100,
/// 101 and 200 are set.
#[test]
fn writes_through_views_mark_their_memory_pages() {
    let shader = with_view_marks(|| lowered(&program())).expect("lower");
    assert_eq!(shader.root_srvs, [SLOT_VIEW_MARKS]);
    assert_eq!(shader.root_uavs, [SLOT_VIEW_WRITES]);
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut shader.dxil.clone()).expect("DXIL validation failed");
    }
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let value = 0x1234_5678;
    let marks = vec![100, 0xFFF0, VIEW_MARK_NONE, 0, 200, 0];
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
            ud[u.index as usize] = if u.root == RootType::Constants { value } else { 0 };
        }
        // Root parameters after the user data by slot: the bitmap (249), the table (250).
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![
                        (0, Root::Constants(ud)),
                        (1, Root::Uav(8)),
                        (2, Root::View { srv: true, data: marks.clone() }),
                    ],
                    views: &[View::RawUav(8), View::RawUav(8), View::RawUav(8)],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .unwrap_or_else(|e| panic!("{label}: dispatch failed: {e}"));
        assert_eq!(out[0], [value, 0, 0, value, value, value, value, 0], "{label}: view 0");
        assert_eq!(out[1][1], value, "{label}: view 1");
        assert_eq!(out[2][2], value, "{label}: the atomic");
        let marked: Vec<usize> = (0..out[3].len() * 32)
            .filter(|&b| out[3][b / 32] >> (b % 32) & 1 != 0)
            .collect();
        assert_eq!(marked, [100, 101, 200], "{label}: pages");
        ran += 1;
    }
    assert!(ran > 0, "no SM 6.6 device");
}
