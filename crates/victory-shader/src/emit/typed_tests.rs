//! Typed buffer loads (`buffer_load_format_*`) as the translator declares them, 32-bit float
//! components, run on the card over typed views of 32-bit formats. The console moves a
//! 32-bit channel's bits whatever its number format; the host gives the bits only where the
//! view's format is the float one the shader declares (`victory-gpu`
//! `descriptor/host.rs`, `bit_exact_format`, fxceless/victory-fork#684): integers small
//! enough to be float denormals and NaNs among them.

use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32_SINT, DXGI_FORMAT_R32_UINT,
};

use super::host::{Dispatch, Host, Root, Stride, View};
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

const THREADS: u32 = 32;

/// Thread t loads element t of the typed buffer at heap index 0 with `buffer_load_format_x`
/// and stores the dword it got to dword t of the raw UAV at heap index 1.
fn program() -> NativeProgram {
    let words: [u32; 15] = [
        0xBE86_0304, // s_mov_b32 s6, s4
        0xBE87_0380, // s_mov_b32 s7, 0
        0xF408_0203,
        0xFA00_0000, // s_load_dwordx4 s[8:11], s[6:7], 0
        0xF408_0303,
        0xFA00_0020, // s_load_dwordx4 s[12:15], s[6:7], 0x20
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0xE000_2000,
        0x8002_0100, // buffer_load_format_x v1, v0, s[8:11], 0 idxen
        0xBF8C_3F70, // s_waitcnt vmcnt(0)
        0x3404_0082, // v_lshlrev_b32 v2, 2, v0
        0xE070_1000,
        0x8003_0102, // buffer_store_dword v1, v2, s[12:15], 0 offen
        0xBF81_0000, // s_endpgm
        0xBF81_0000,
    ];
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
        used: vec![table(ResourceType::Srv, 0), table(ResourceType::Uav, 8)],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1, // 5 user SGPRs: s0..s4
            threads: [THREADS, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

fn lowered(native: &NativeProgram) -> HostShader {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("track");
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
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    shader
}

/// What the program stores over a typed view in `format` of `data`; None without a device.
fn loaded(shader: &HostShader, format: DXGI_FORMAT, data: &[u32]) -> Option<Vec<u32>> {
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return None;
    };
    let (root, pso) = host.compute_pipeline(shader).expect("compute_pipeline");
    let ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    let views = [
        View::Buffer {
            data,
            stride: Stride::Format(format, 4),
        },
        View::RawUav(THREADS),
    ];
    let out = host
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
    Some(out[0].clone())
}

/// The bits a float load through an `R32_FLOAT` view gives are the buffer's, for integers
/// that are float denormals and for NaNs; through the title's own `R32_UINT` and `R32_SINT`
/// the same load is a format the shader does not declare (D3D12's debug layer reports a
/// format-class mismatch), and what comes back is printed, not asserted.
#[test]
fn a_typed_load_of_a_32_bit_view_moves_the_bits_in_the_float_format() {
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let data: Vec<u32> = [
        0u32,
        1,
        5,
        0x7F_FFFF,
        0x80_0000,
        1000,
        0x8000_0000,
        0x8000_0001,
        0x7F80_0001, // signalling NaN
        0x7FC0_0000,
        0xFFFF_FFFF,
        0x7F80_0000,
        0x3F80_0000,
        0xDEAD_BEEF,
    ]
    .into_iter()
    .cycle()
    .take(THREADS as usize)
    .collect();
    let shader = lowered(&program());
    let Some(got) = loaded(&shader, DXGI_FORMAT_R32_FLOAT, &data) else {
        return;
    };
    assert_eq!(got, data, "R32_FLOAT");
    for (format, name) in [
        (DXGI_FORMAT_R32_UINT, "R32_UINT"),
        (DXGI_FORMAT_R32_SINT, "R32_SINT"),
    ] {
        let Some(got) = loaded(&shader, format, &data) else {
            return;
        };
        let differ = got.iter().zip(&data).filter(|(a, b)| a != b).count();
        eprintln!("{name} view: {differ} of {THREADS} dwords differ from the buffer's: {got:x?}");
    }
}
