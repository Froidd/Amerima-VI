//! Cross-lane instructions outside whole-wave sections, on compute programs of one or two
//! console waves: each thread stores its result to its own dword of a raw UAV, which is
//! checked lane by lane against the GFX10 ISA's rule. Lowered, validated by `dxil.dll` when
//! present, and run on the hardware adapter (a host that takes the program's waves).

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// A compute program of `threads` threads (the thread index in v0) with 4 root constants
/// in s0..s3 and a raw UAV's descriptor loaded into s[8:11], then `body`.
fn native(body: &[u32], wave64: bool, threads: u32) -> NativeProgram {
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25, // s_load_dwordx4 s[8:11], s[4:5], 0
    ];
    words.extend_from_slice(body);
    words.push(S_ENDPGM);
    NativeProgram {
        stage: HwStage::Cs,
        wave64,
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
            threads: [threads, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `native` lowered for a host of 32-lane waves (the test machine's), and validated.
fn lowered(native: &NativeProgram) -> Result<HostShader, &'static str> {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res =
        resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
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
    let lowered = lowered.map_err(|e| match e {
        crate::ShaderError::Unsupported { what, .. } => what,
        _ => "another error",
    })?;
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
    Ok(shader)
}

/// Runs `shader` once per set of root constants on the hardware adapter and gives each
/// set's first `threads` dwords of the UAV; `None` without a hardware adapter that takes it.
fn run(shader: &HostShader, cases: &[[u32; 4]], threads: u32) -> Option<Vec<Vec<u32>>> {
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return None;
    };
    let (root, pso) = match host.compute_pipeline(shader) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("the hardware device does not take this program (its waves?): {e}; not run");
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
        let views = [View::RawUav(threads.max(64))];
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
        out.push(r[0][..threads as usize].to_vec());
    }
    Some(out)
}

/// VOP3 `v_permlane16_b32` (`x16`: `v_permlanex16_b32`) `v2, v1, s0, s1` with op_sel
/// `opsel` (bit 0 fetch-inactive, bit 1 bound_ctrl).
fn permlane(x16: bool, opsel: u32) -> [u32; 2] {
    let op = if x16 { 0x378 } else { 0x377 };
    [
        0xD400_0000 | (op & 0x3FF) << 16 | opsel << 11 | 2,
        0x101 | 1 << 18, // src0 v1, src1 s0, src2 s1
    ]
}

/// The program around [`permlane`]: v1 = 0x100 + thread, v2 = 0xdead0000 | thread (the old
/// value); the threads below s2 run the permute (`branch`: past an `s_cbranch_execz`, so that
/// the others leave; else they stay with EXEC clear; `all`: every thread runs it, s2 is not
/// read); every thread stores v2 to its dword.
fn permlane_program(
    x16: bool,
    opsel: u32,
    wave64: bool,
    threads: u32,
    branch: bool,
    all: bool,
) -> NativeProgram {
    let mut words = vec![
        0x4A02_00FF,
        0x0000_0100, // v_add_nc_u32 v1, 0x100, v0
        0x3804_00FF,
        0xDEAD_0000, // v_or_b32 v2, 0xdead0000, v0
    ];
    if !all {
        words.extend_from_slice(&[
            0x7D88_0002, // v_cmp_gt_u32 vcc, s2, v0
            if wave64 {
                0xBE8C_246A // s_and_saveexec_b64 s[12:13], vcc
            } else {
                0xBE8C_3C6A // s_and_saveexec_b32 s12, vcc_lo
            },
        ]);
        if branch {
            words.push(0xBF88_0002); // s_cbranch_execz past the permute
        }
    }
    words.extend_from_slice(&permlane(x16, opsel));
    if !all {
        words.push(if wave64 {
            0xBEFE_040C // s_mov_b64 exec, s[12:13]
        } else {
            0xBEFE_030C // s_mov_b32 exec_lo, s12
        });
    }
    words.extend_from_slice(&[
        0x3406_0082, // v_lshlrev_b32 v3, 2, v0
        0x38 << 26 | 0x1C << 18 | 1 << 12,
        0x80 << 24 | 2 << 16 | 2 << 8 | 3, // buffer_store_dword v2, v3, s[8:11], 0 offen
    ]);
    native(&words, wave64, threads)
}

/// What thread `t` holds after the permute, by the ISA: console waves of `wave` lanes, the
/// threads below `case[2]` in EXEC.
fn permlane_reference(t: u32, wave: u32, x16: bool, opsel: u32, case: [u32; 4]) -> u32 {
    let (sel, below) = (u64::from(case[0]) | u64::from(case[1]) << 32, case[2]);
    let old = 0xDEAD_0000 | t;
    if t >= below {
        return old;
    }
    let (base, lane) = (t & !(wave - 1), t & (wave - 1));
    let pick = (sel >> (4 * (lane & 15)) & 15) as u32;
    let row = if x16 { (lane & !15) ^ 16 } else { lane & !15 };
    let src = base + (row | pick);
    if src < below || opsel & 1 != 0 {
        0x100 + src
    } else if opsel & 2 != 0 {
        0
    } else {
        old
    }
}

#[test]
fn lane_permutes_read_the_lane_the_select_names_in_the_row_the_isa_gives() {
    let sels = [
        [0, 0, 0, 0],
        [0x7654_3210, 0xFEDC_BA98, 0, 0],
        [0x89AB_CDEF, 0x0123_4567, 0, 0],
        [0x3A1F_0C92, 0x5E7D_4B68, 0, 0],
    ];
    let mut ran = false;
    for (wave64, threads) in [(false, 64), (true, 64)] {
        for x16 in [false, true] {
            // (op_sel, branch, every thread runs it)
            let forms = [
                (0, false, false),
                (2, false, false),
                (0, true, false),
                (2, true, false),
                (1, false, false),
                (1, false, true),
                (3, false, true),
                (0, false, true),
            ];
            for (opsel, branch, all) in forms {
                let native = permlane_program(x16, opsel, wave64, threads, branch, all);
                let shader = match lowered(&native) {
                    Ok(s) => s,
                    // fetch-inactive where lanes have EXEC clear: refused
                    Err(why) if opsel & 1 != 0 && !all => {
                        assert_eq!(why, "a lane permute reading lanes outside EXEC");
                        continue;
                    }
                    Err(why) => panic!("x16 {x16} op_sel {opsel} wave64 {wave64}: {why}"),
                };
                // every lane, none, part of a row, part of the second half
                let mut cases = Vec::new();
                for s in sels {
                    for below in if all {
                        vec![64]
                    } else {
                        vec![64, 0, 5, 21, 40]
                    } {
                        cases.push([s[0], s[1], below, 0]);
                    }
                }
                let Some(out) = run(&shader, &cases, threads) else {
                    continue;
                };
                ran = true;
                for (case, got) in cases.iter().zip(&out) {
                    for t in 0..threads {
                        let wave = if wave64 { 64 } else { 32 };
                        let want = permlane_reference(t, wave, x16, opsel, *case);
                        assert_eq!(
                            got[t as usize], want,
                            "x16 {x16} op_sel {opsel} branch {branch} all {all} wave64 {wave64} case {case:08x?} thread {t}"
                        );
                    }
                }
            }
        }
    }
    if ran {
        eprintln!("ran on the hardware device");
    }
}

/// `WaveActiveSum` of a double as the console compiler expands it (the title's compute
/// programs that count lanes in doubles): thread t's term in v[19:20], lo = t * 0x9e3779b9
/// and hi = s3 + (t << s1); the threads below s2 take part, the others add +0. In a
/// whole-wave section each lane takes its term or +0, then adds its neighbour's partial sum
/// read by DPP8, `row_mirror`, `v_permlanex16_b32` and (wave64) `v_readlane_b32` of lane
/// 32; lane 0's sum goes to s[12:13], whose dwords and `v_cvt_f32_f64` of it are stored to
/// dwords 0 to 2.
fn double_sum_program(wave64: bool) -> NativeProgram {
    let mut words = vec![
        0xBE8E_03FF,
        0x9E37_79B9, // s_mov_b32 s14, 0x9e3779b9
        0xD569_0013,
        0x0000_1D00, // v_mul_lo_u32 v19, v0, s14
        0x3428_0001, // v_lshlrev_b32 v20, s1, v0
        0x4A28_2803, // v_add_nc_u32 v20, s3, v20
        0x7D88_0002, // v_cmp_gt_u32 vcc, s2, v0
        0xBE86_25C1, // s_or_saveexec_b64 s[6:7], -1 (wave32: the b32 form below)
        0x7E04_0280, // v_mov_b32 v2, 0
        0x7E06_0280, // v_mov_b32 v3, 0
        0x8790_066A, // s_and_b64 s[16:17], vcc, s[6:7]
        0xD501_0002,
        0x0042_2702, // v_cndmask_b32 v2, v2, v19, s[16:17]
        0xD501_0003,
        0x0042_2903, // v_cndmask_b32 v3, v3, v20, s[16:17]
    ];
    if !wave64 {
        words[7] = 0xBE86_3DC1; // s_or_saveexec_b32 s6, -1
        words[10] = 0x8710_066A; // s_and_b32 s16, vcc_lo, s6
    }
    for sel in [0x00DE_54C1, 0x0093_6012, 0x0000_0924] {
        words.extend_from_slice(&[
            0x7E08_02E9,
            sel << 8 | 0x02, // v_mov_b32 v4, v2 dpp8
            0x7E0A_02E9,
            sel << 8 | 0x03, // v_mov_b32 v5, v3 dpp8
            0xD564_0002,
            0x0002_0504, // v_add_f64 v[2:3], v[4:5], v[2:3]
        ]);
    }
    words.extend_from_slice(&[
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
    ]);
    if wave64 {
        words.extend_from_slice(&[
            0xD760_0012,
            0x0001_4102, // v_readlane_b32 s18, v2, 32
            0xD760_0013,
            0x0001_4103, // v_readlane_b32 s19, v3, 32
            0xD564_0002,
            0x0002_0412, // v_add_f64 v[2:3], s[18:19], v[2:3]
        ]);
    }
    words.extend_from_slice(&[
        0xD760_0012,
        0x0001_0102, // v_readlane_b32 s18, v2, 0
        0xD760_0013,
        0x0001_0103, // v_readlane_b32 s19, v3, 0
        0xBE8C_0312, // s_mov_b32 s12, s18
        0xBE8D_0313, // s_mov_b32 s13, s19
        if wave64 {
            0xBEFE_0406 // s_mov_b64 exec, s[6:7]
        } else {
            0xBEFE_0306 // s_mov_b32 exec_lo, s6
        },
        0x7E0C_020C, // v_mov_b32 v6, s12
        0x7E0E_020D, // v_mov_b32 v7, s13
        0x7E10_1E0C, // v_cvt_f32_f64 v8, s[12:13]
    ]);
    for (k, v) in [6u32, 7, 8].into_iter().enumerate() {
        words.extend_from_slice(&[
            0x38 << 26 | 0x1C << 18 | (4 * k as u32),
            0x80 << 24 | 2 << 16 | v << 8, // buffer_store_dword v, off, s[8:11], 0 offset:4k
        ]);
    }
    native(&words, wave64, if wave64 { 64 } else { 32 })
}

#[test]
fn a_wave_sum_of_doubles_is_the_consoles_tree_bit_for_bit() {
    // (s1 shift, s3 high dword base): normal doubles of exponents 1 to 16, and denormals
    let scales = [(18u32, 0x4000_0000u32), (0, 0)];
    for wave64 in [true, false] {
        let lanes = if wave64 { 64 } else { 32 };
        let native = double_sum_program(wave64);
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let adds = p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| i.name() == "v_add_f64");
        assert_eq!(adds.count(), if wave64 { 6 } else { 5 });
        let shader = lowered(&native).unwrap_or_else(|why| panic!("wave64 {wave64}: {why}"));
        let mut cases = Vec::new();
        for (shift, base) in scales {
            for below in [lanes, 0, 23, 37] {
                cases.push([0, shift, below, base]);
            }
        }
        let Some(out) = run(&shader, &cases, 64) else {
            continue;
        };
        for (case, got) in cases.iter().zip(&out) {
            let [_, shift, below, base] = *case;
            let term = |t: u32| {
                if t >= below {
                    return 0.0;
                }
                let lo = t.wrapping_mul(0x9E37_79B9);
                let hi = base.wrapping_add(t << shift);
                f64::from_bits(u64::from(hi) << 32 | u64::from(lo))
            };
            let terms: Vec<f64> = (0..lanes).map(term).collect();
            let mut tree = terms.clone();
            while tree.len() > 1 {
                tree = tree.chunks(2).map(|c| c[0] + c[1]).collect();
            }
            let sum = tree[0];
            if below == lanes && base != 0 {
                let in_a_row: f64 = terms.iter().sum();
                assert_ne!(
                    sum.to_bits(),
                    in_a_row.to_bits(),
                    "these terms tell the tree from a row"
                );
            }
            let bits = sum.to_bits();
            let want = [bits as u32, (bits >> 32) as u32, (sum as f32).to_bits()];
            assert_eq!(got[..3], want, "wave64 {wave64} case {case:08x?}: {sum:e}");
        }
        eprintln!("ran on the hardware device: wave64 {wave64}");
    }
}
