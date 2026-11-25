//! Descriptors read as numbers: a compute program loads a texture's descriptor from the
//! view heap at an index from its constants, nothing in it uses that descriptor, and it
//! stores dwords 1 to 4 (the size fields) as numbers. The host's table of view kinds by
//! heap slot (`SLOT_KINDS`) tells the translation which kind of handle gives the sizes.
//! Lowered, validated by `dxil.dll` when present, run on the hardware adapter and WARP,
//! and checked field by field against the GFX10 image descriptor's layout.

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, SLOT_KIND_UAV, SLOT_KINDS, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// MUBUF `buffer_store_dword vdata, off, s[8:11], 0 offset:byte_off`.
const fn buffer_store_dword(vdata: u8, byte_off: u16) -> [u32; 2] {
    [
        0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
        0x80 << 24 | 2 << 16 | (vdata as u32) << 8,
    ]
}

/// One thread: the descriptor at heap slot s0 (a root constant) loaded into s[20:27],
/// dwords `from..from + 4` of it moved to v0..v3 and stored to dwords 0..3 of the raw UAV
/// at heap slot 0 (the table at s4).
fn program(from: u8) -> NativeProgram {
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0xBE87_0380, // s_mov_b32 s7, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25,   // s_load_dwordx4 s[8:11], s[4:5], 0
        0x8F0C_8500, // s_lshl_b32 s12, s0, 5
        0xF40C_0503,
        0x1800_0000, // s_load_dwordx8 s[20:27], s[6:7], s12
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
    ];
    for k in 0..4u8 {
        words.push(0x7E00_0200 | u32::from(k) << 17 | u32::from(20 + from + k)); // v_mov_b32 vk, s(20 + from + k)
    }
    for k in 0..4u8 {
        words.extend_from_slice(&buffer_store_dword(k, 4 * u16::from(k)));
    }
    words.push(S_ENDPGM);
    let param = |root, user_data, sgprs, slot| RootParam {
        root,
        table_offset_dwords: 0,
        sgprs,
        base_register: 0,
        user_data,
        slot,
    };
    NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
        layout: vec![
            param(RootType::Constants, 0, 4, 0),
            param(RootType::Table, 4, 1, 1),
            param(RootType::ResourceHeap, 6, 1, 2),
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
            rsrc2: 7 << 1, // 7 user SGPRs: s0..s6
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

/// Dwords 1 to 4 of the GFX10 descriptor of a 2D texture of one level, as far as the
/// size fields go: width - 1 split over dword 1 bits 30-31 and dword 2 bits 0-11, height
/// - 1 at dword 2 bit 14, identity swizzle and type 9 (2D) in dword 3, depth 0.
fn sizes_2d(w: u32, h: u32) -> [u32; 4] {
    [
        (w - 1) << 30,
        ((w - 1) >> 2 & 0x3FFF) | (h - 1) << 14,
        0x9000_0FAC,
        0,
    ]
}

#[test]
fn a_heap_textures_sizes_read_as_numbers_come_from_the_view_its_slot_holds() {
    // the descriptor's address dword read as a number still stops the program
    match lowered(&program(0)) {
        Err(ShaderError::Unsupported { what, .. }) => {
            assert_eq!(what, "a descriptor's address or format read as data");
        }
        other => panic!("dword 0 read as a number: {:?}", other.map(|_| ())),
    }
    let shader = lowered(&program(1)).expect("lower");
    assert!(
        shader.root_srvs.contains(&SLOT_KINDS),
        "{:?}",
        shader.root_srvs
    );
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    // heap: 0 the UAV the results go to, then textures of these sizes (the widest one
    // fills all 14 bits of the width), a cube and an unordered 2D texture
    let sizes = [(1u32, 1u32), (5, 3), (1000, 7), (16384, 2), (3, 16384)];
    let texels: Vec<Vec<[f32; 4]>> = sizes
        .iter()
        .map(|&(w, h)| vec![[0.0; 4]; (w * h) as usize])
        .collect();
    let cube = vec![[0.0f32; 4]; 6 * 4 * 4];
    let mut views = vec![View::RawUav(64)];
    views.extend(
        sizes
            .iter()
            .zip(&texels)
            .map(|(&(w, h), t)| View::Texture(w, h, t)),
    );
    views.push(View::Cube(4, &cube));
    views.push(View::TextureUav(9, 33));
    let (cube_slot, uav_slot) = (1 + sizes.len() as u32, 2 + sizes.len() as u32);
    // what the host's table holds for those slots (0 for the buffer: no texture)
    let mut kinds = vec![0u32];
    kinds.extend(sizes.iter().map(|_| 2));
    kinds.extend([5, 2 | SLOT_KIND_UAV]);
    // (slot, the four dwords)
    let mut cases: Vec<(u32, [u32; 4])> = sizes
        .iter()
        .enumerate()
        .map(|(i, &(w, h))| (1 + i as u32, sizes_2d(w, h)))
        .collect();
    // a cube, the buffer: no 2D texture there, zeros; the unordered texture: its sizes, one level
    cases.extend([
        (cube_slot, [0; 4]),
        (0, [0; 4]),
        (uav_slot, sizes_2d(9, 33)),
    ]);
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {label} device; skipped");
            continue;
        };
        let (root, pso) = host
            .compute_pipeline(&shader)
            .unwrap_or_else(|e| panic!("{label}: compute_pipeline failed: {e}"));
        for &(slot, want) in &cases {
            let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
            for u in &shader.user_data {
                ud[u.index as usize] = match (u.root, u.slot) {
                    (RootType::Constants, 0) => [slot, 0, 0, 0][u.dword as usize],
                    (RootType::Table, 1) | (RootType::ResourceHeap, 2) => 0,
                    other => panic!("unexpected user data {other:?}"),
                };
            }
            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![
                            (0, Root::Constants(ud)),
                            (
                                1,
                                Root::View {
                                    srv: true,
                                    data: kinds.clone(),
                                },
                            ),
                        ],
                        views: &views,
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap_or_else(|e| panic!("{label}: dispatch failed: {e}"));
            assert_eq!(out[0][..4], want, "{label}: slot {slot}");
        }
        ran += 1;
    }
    assert!(ran > 0, "no SM 6.6 device");
}

/// The title's trace programs that find their ray-tracing structure through a buffer
/// view picked from the heap: one thread loads the descriptor at heap slot s0 into
/// s[20:23], masks the 40-bit address out of dwords 0 and 1 as they do, and stores dwords
/// 0 and 1 and the two masked halves to dwords 0..3 of the UAV.
fn address_program() -> NativeProgram {
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0xBE87_0380, // s_mov_b32 s7, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25,   // s_load_dwordx4 s[8:11], s[4:5], 0
        0x8F0C_8500, // s_lshl_b32 s12, s0, 5
        0xF408_0503,
        0x1800_0000, // s_load_dwordx4 s[20:23], s[6:7], s12
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0x8710_FF14,
        0xFFFF_FF00, // s_and_b32 s16, s20, 0xffffff00
        0x8711_FF15,
        0x0000_00FF, // s_and_b32 s17, s21, 0xff
    ];
    for (k, s) in [20u32, 21, 16, 17].into_iter().enumerate() {
        words.push(0x7E00_0200 | (k as u32) << 17 | s); // v_mov_b32 vk, s
    }
    for k in 0..4u8 {
        words.extend_from_slice(&buffer_store_dword(k, 4 * u16::from(k)));
    }
    words.push(S_ENDPGM);
    NativeProgram {
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        ..program(1)
    }
}

#[test]
fn a_heap_buffer_views_address_read_as_a_number_comes_from_the_hosts_table() {
    use super::SLOT_ADDRESSES;
    let shader = lowered(&address_program()).expect("lower");
    assert_eq!(shader.root_srvs, [SLOT_ADDRESSES], "{:?}", shader.root_srvs);
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    // heap: 0 the UAV the results go to, then buffers; the host's table holds two
    // dwords per slot (the address's low 32 bits, then the rest), 0 for a slot with no
    // buffer view
    let views = vec![
        View::RawUav(64),
        View::RawUav(64),
        View::RawUav(64),
        View::RawUav(64),
    ];
    let addresses: [(u32, u32); 4] = [(0, 0), (0xCDEF_0100, 0xAB), (0xFFFF_FFFF, 0x1234), (0, 0)];
    let table: Vec<u32> = addresses.iter().flat_map(|&(lo, hi)| [lo, hi]).collect();
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {label} device; skipped");
            continue;
        };
        let (root, pso) = host
            .compute_pipeline(&shader)
            .unwrap_or_else(|e| panic!("{label}: compute_pipeline failed: {e}"));
        for (slot, &(lo, hi)) in addresses.iter().enumerate().skip(1) {
            let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
            for u in &shader.user_data {
                ud[u.index as usize] = match (u.root, u.slot) {
                    (RootType::Constants, 0) => [slot as u32, 0, 0, 0][u.dword as usize],
                    (RootType::Table, 1) | (RootType::ResourceHeap, 2) => 0,
                    other => panic!("unexpected user data {other:?}"),
                };
            }
            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![
                            (0, Root::Constants(ud)),
                            (
                                1,
                                Root::View {
                                    srv: true,
                                    data: table.clone(),
                                },
                            ),
                        ],
                        views: &views,
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap_or_else(|e| panic!("{label}: dispatch failed: {e}"));
            let want = [lo, hi, lo & 0xFFFF_FF00, hi & 0xFF];
            assert_eq!(out[0][..4], want, "{label}: slot {slot}");
        }
        ran += 1;
    }
    assert!(ran > 0, "no SM 6.6 device");
}

#[test]
fn slot_kinds_name_each_texture_view_dimension_and_nothing_else() {
    use super::slot_kind;
    // shader views: buffer, 1D, 1D array, 2D, 2D array, 2D MS, 2D MS array, 3D, cube, cube
    // array, ray-tracing structure
    let srv: Vec<u32> = (1..=11).map(|d| slot_kind(d, false)).collect();
    assert_eq!(srv, [0, 1, 6, 2, 7, 3, 8, 4, 5, 9, 0]);
    // unordered access views: buffer, 1D, 1D array, 2D, 2D array, 2D MS, 2D MS array, 3D
    let uav: Vec<u32> = (1..=8).map(|d| slot_kind(d, true)).collect();
    let u = SLOT_KIND_UAV;
    assert_eq!(uav, [0, 1 | u, 6 | u, 2 | u, 7 | u, 3 | u, 8 | u, 4 | u]);
    assert_eq!(slot_kind(0, false), 0);
}

/// One thread: the UAV at table dword 0 into s[8:11], the descriptor of the buffer view at
/// table dword 8 (nothing uses it) into s[12:15], and its dword `read` stored to dword 0.
fn table_program(read: u8) -> NativeProgram {
    let words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25, // s_load_dwordx4 s[8:11], s[4:5], 0
        0x3D << 26 | 0x02 << 18 | 12 << 6 | 2,
        125 << 25 | 0x20,                   // s_load_dwordx4 s[12:15], s[4:5], 0x20
        0xBF8C_C07F,                        // s_waitcnt lgkmcnt(0)
        0x7E00_0200 | u32::from(12 + read), // v_mov_b32 v0, s(12 + read)
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
        S_ENDPGM,
    ];
    let entry = |kind, table_offset_dwords| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: 0,
        stride: 16,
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
        used: vec![entry(ResourceType::Uav, 0), entry(ResourceType::Srv, 8)],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1,
            threads: [1, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

#[test]
fn a_table_buffers_record_count_read_as_a_number_comes_from_the_host() {
    use super::{USER_VIEW_ADDRESS, USER_VIEW_RECORDS};
    // dword 3 (formats) has no value
    match lowered(&table_program(3)) {
        Err(ShaderError::Unsupported { what, .. }) => {
            assert_eq!(what, "a descriptor's address or format read as data");
        }
        other => panic!("dword 3 read as a number: {:?}", other.map(|_| ())),
    }
    let shader = lowered(&table_program(2)).expect("lower");
    let asks = |kind| {
        shader
            .user_data
            .iter()
            .any(|u| u.root == RootType::Other(kind) && u.slot == 1 && u.dword == 8)
    };
    assert!(asks(USER_VIEW_RECORDS), "{:?}", shader.user_data);
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    // the host's word, whatever it is, is what dword 2 holds
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; skipped");
        return;
    };
    let (root, pso) = host.compute_pipeline(&shader).expect("compute_pipeline");
    for records in [0u32, 1, 0x1234_5678, u32::MAX] {
        let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        for u in &shader.user_data {
            ud[u.index as usize] = match u.root {
                RootType::Other(k) if k == USER_VIEW_RECORDS => records,
                RootType::Other(k) if k == USER_VIEW_ADDRESS || k == USER_VIEW_ADDRESS + 1 => 0,
                RootType::Table | RootType::Constants => 0,
                other => panic!("unexpected user data {other:?}"),
            };
        }
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud))],
                    views: &[View::RawUav(64)],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
        assert_eq!(out[0][0], records);
    }
}
