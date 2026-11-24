//! End-to-end tests of code tables the program addresses whole: a
//! synthetic GFX10 compute program computes the address of a dword in the
//! constant table after its code from `s_getpc_b64` in VGPRs, then reads it
//! back to SGPRs with `v_readfirstlane_b32` for `s_load_dword`, or loads
//! through VGPR addresses joined by control flow. Lowered to DXIL,
//! validated, and run on the hardware adapter and WARP.

use super::host::{Dispatch, Host, Root, View, adapters};
use super::{HostShader, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

/// Each lane computes entry `lane + 1` of the table after the code in
/// v[1:2], `s_load_dword` reads the entry at the first lane's address
/// (entry 1), and every lane stores it to dword `lane` of the UAV at table
/// entry 0 (s4).
const FIRST_LANE: &[u32] = &[
    0xBE85_0380, // 0: s_mov_b32 s5, 0
    0xF408_0202,
    0xFA00_0000, // 4: s_load_dwordx4 s[8:11], s[4:5], 0x0
    0x4A02_0081, // 12: v_add_nc_u32 v1, 1, v0
    0xBE80_1F00, // 16: s_getpc_b64 s[0:1] (20)
    0x8000_FF00,
    76,          // 20: s_add_u32 s0, s0, 76 (the table at 96)
    0x8201_8001, // 28: s_addc_u32 s1, s1, 0
    0x3004_029F, // 32: v_ashrrev_i32 v2, 31, v1
    0xD6FF_0001,
    0x0002_0282, // 36: v_lshlrev_b64 v[1:2], 2, v[1:2]
    0xD70F_6A01,
    0x0000_0101, // 44: v_add_co_u32 v1, vcc_lo, v1, s0
    0x5004_0401, // 52: v_add_co_ci_u32 v2, vcc_lo, s1, v2, vcc_lo
    0x7E04_0501, // 56: v_readfirstlane_b32 s2, v1
    0x7E06_0502, // 60: v_readfirstlane_b32 s3, v2
    0xF400_0301,
    0xFA00_0000, // 64: s_load_dword s12, s[2:3], 0x0
    0x340A_0082, // 72: v_lshlrev_b32 v5, 2, v0
    0xBF8C_C07F, // 76: s_waitcnt lgkmcnt(0)
    0x7E02_020C, // 80: v_mov_b32 v1, s12
    0xE070_1000,
    0x8002_0105, // 84: buffer_store_dword v1, v5, s[8:11], 0 offen
    0xBF81_0000, // 92: s_endpgm
    0x11,        // 96: the table
    0x22,
    0x33,
    0x44,
];

/// A uniform branch picks one of two tables after the code (taken here:
/// s6 is 0); each path computes the address of entry `lane & 3` in v[3:4]
/// from its own `s_getpc_b64`, and `global_load_dword` reads at the address
/// the join holds. Every lane stores its entry to dword `lane` of the UAV.
const JOINED: &[u32] = &[
    0xBE85_0380, // 0: s_mov_b32 s5, 0
    0xF408_0202,
    0xFA00_0000, // 4: s_load_dwordx4 s[8:11], s[4:5], 0x0
    0x3602_0083, // 12: v_and_b32 v1, 3, v0
    0x3402_0282, // 16: v_lshlrev_b32 v1, 2, v1
    0x7E04_0280, // 20: v_mov_b32 v2, 0
    0xBE86_0380, // 24: s_mov_b32 s6, 0
    0xBF06_8006, // 28: s_cmp_eq_u32 s6, 0
    0xBF85_0008, // 32: s_cbranch_scc1 68
    0xBE80_1F00, // 36: s_getpc_b64 s[0:1] (40)
    0x8000_FF00,
    84,          // 40: s_add_u32 s0, s0, 84 (table A at 124)
    0x8201_8001, // 48: s_addc_u32 s1, s1, 0
    0xD70F_6A03,
    0x0000_0101, // 52: v_add_co_u32 v3, vcc_lo, v1, s0
    0x5008_0401, // 60: v_add_co_ci_u32 v4, vcc_lo, s1, v2, vcc_lo
    0xBF82_0007, // 64: s_branch 96
    0xBE80_1F00, // 68: s_getpc_b64 s[0:1] (72)
    0x8000_FF00,
    68,          // 72: s_add_u32 s0, s0, 68 (table B at 140)
    0x8201_8001, // 80: s_addc_u32 s1, s1, 0
    0xD70F_6A03,
    0x0000_0101, // 84: v_add_co_u32 v3, vcc_lo, v1, s0
    0x5008_0401, // 92: v_add_co_ci_u32 v4, vcc_lo, s1, v2, vcc_lo
    0xDC30_8000,
    0x057D_0003, // 96: global_load_dword v5, v[3:4], off
    0x340C_0082, // 104: v_lshlrev_b32 v6, 2, v0
    0xBF8C_0000, // 108: s_waitcnt 0
    0xE070_1000,
    0x8002_0506, // 112: buffer_store_dword v5, v6, s[8:11], 0 offen
    0xBF81_0000, // 120: s_endpgm
    0x11,        // 124: table A
    0x22,
    0x33,
    0x44,
    0x55, // 140: table B
    0x66,
    0x77,
    0x88,
];

fn native(program: &[u32]) -> NativeProgram {
    NativeProgram {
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
        code: program.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `program` for `target`'s waves, validated.
fn emit(program: &[u32], target: super::Target) -> Result<HostShader, ShaderError> {
    let native = native(program);
    let c = crate::Container {
        digest: [0; 16],
        version: (1, 0),
        parts: vec![],
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("track");
    let io = io::raise(&p, &native).expect("io::raise");
    let shader = super::emit(&c, &native, &p, &st, &io, &res, target)?;
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut shader.dxil.clone())
            .expect("DXIL validation failed");
    } else {
        eprintln!("no dxil.dll; validation skipped");
    }
    Ok(shader)
}

/// The UAV's 32 dwords after one group of `program`, translated for each
/// hardware adapter and WARP that runs SM 6.6 (and that the program can be
/// translated for); with `whole_wave`, only where a host wave holds the
/// console's 32 lanes (a first-lane read on WARP's narrower waves reads the
/// host wave's first lane).
fn run(program: &[u32], whole_wave: bool) -> Vec<(String, Vec<u32>)> {
    emit(program, super::Target::ANY).expect("emit");
    let views = [View::RawUav(32)];
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut hosts: Vec<(String, Result<Host, String>)> = adapters()
        .unwrap_or_default()
        .into_iter()
        .map(|name| {
            let host = Host::on(&name);
            (name, host)
        })
        .collect();
    hosts.push(("warp".into(), Host::new(true)));
    let mut out = Vec::new();
    for (label, host) in hosts {
        let host = match host {
            Ok(h) => h,
            Err(e) => {
                eprintln!("{label}: no SM 6.6 device ({e}); skipped");
                continue;
            }
        };
        if whole_wave && host.target().lanes_max < 32 {
            eprintln!("{label}: waves narrower than the console's; skipped");
            continue;
        }
        let shader = match emit(program, host.target()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{label}: not translated for its waves ({e}); skipped");
                continue;
            }
        };
        let (root, pso) = host
            .compute_pipeline(&shader)
            .unwrap_or_else(|e| panic!("{label}: compute_pipeline failed: {e}"));
        let ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        let mut words = host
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
        out.push((label, words.remove(0)));
    }
    if out.is_empty() {
        eprintln!("no SM 6.6 device; only translated and validated");
    }
    out
}

#[test]
fn a_code_address_read_back_from_the_first_lane_loads_its_entry() {
    for (label, words) in run(FIRST_LANE, true) {
        // Lane 0's entry, 1, in every lane: not each lane's own.
        assert_eq!(words, vec![0x22u32; 32], "{label}");
        eprintln!("{label}: exact");
    }
}

#[test]
fn code_addresses_joined_by_control_flow_load_per_lane() {
    for (label, words) in run(JOINED, false) {
        let want: Vec<u32> = (0..32).map(|l| 0x55 + 0x11 * (l & 3)).collect();
        assert_eq!(words, want, "{label}");
        eprintln!("{label}: exact");
    }
}
