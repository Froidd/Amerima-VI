//! A console wave64 compute program on a host of 32-lane waves in the form with its lane
//! branches taken wave-wide ([`super::widen`]), kept only where every thread of the group is
//! proved to reach each group barrier alike ([`super::bitcode::converge`]): hand-assembled
//! programs of one console wave (64 threads) run on the host GPU in two waves of 32, every
//! console thread's result checked, with inputs for which each host wave on its own (the
//! approximate form) would give something else.

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, validator};
use crate::dxbc::Container;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, ir};

const S_ENDPGM: u32 = 0xBF81_0000;

/// A wave64 compute program of 64 threads (one console wave; the thread index in v0) with 4
/// root constants in s0..s3 and a raw UAV's descriptor in s[8:11], then `body`.
fn native(body: &[u32]) -> NativeProgram {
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
            threads: [64, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `native` in the wave-wide form for a host of 32-lane waves, as `emit` makes it when the
/// barriers are proved (`widen` with `proved`).
fn widened(native: &NativeProgram) -> Result<HostShader, ShaderError> {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let c = Container {
        digest: [0; 16],
        version: (1, 0),
        parts: Vec::new(),
        size: 0,
    };
    let was = super::lower::TEST_HOST_WAVE.replace(Some(32));
    let r = super::widen(&c, native, &p, false, true);
    super::lower::TEST_HOST_WAVE.set(was);
    let (shader, wave) = r?;
    assert_eq!(wave, Some(32), "two host waves of 32");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    Ok(shader)
}

/// Runs `shader` over one thread group with the root constant `s0` and gives the UAV's
/// first `dwords`; None (and a line) without a hardware device that takes waves of 32.
fn on_the_card(shader: &HostShader, s0: u32, dwords: u32) -> Option<Vec<u32>> {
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
        if let (RootType::Constants, 0, 0) = (u.root, u.slot, u.dword) {
            ud[u.index as usize] = s0;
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

/// The title's light loops in which every lane takes every light of the wave's lists
/// (`CS_GatherDiffusion`, 0xc5c on), in small: thread t has light `t >> 1` in its list (v7);
/// inside `if (t < s0)` the lists are ORed over the wave and the wave walks the bits of the
/// OR, every lane adding each light's number to v5; each thread stores v5 to dword t.
/// A host wave walking its own half's OR would leave the other half's lights out: with 33
/// threads in the branch, thread 32 alone has light 16, and the lower half's sums would be
/// 120 where the console's are 136.
fn light_loop() -> NativeProgram {
    let mut words = vec![
        0x7E08_0281, // v_mov_b32 v4, 1
        0x2C0C_0081, // v_lshrrev_b32 v6, 1, v0
        0x340E_0906, // v_lshlrev_b32 v7, v6, v4
        0x7E0A_0280, // v_mov_b32 v5, 0
        0x7D88_0000, // v_cmp_gt_u32 vcc, s0, v0
        0xBE8E_246A, // s_and_saveexec_b64 s[14:15], vcc
        0xBF88_0020, // s_cbranch_execz past the loop (to the restore of EXEC)
    ];
    words.extend_from_slice(&super::wave::WAVE_OR_V7_TO_S7);
    words.extend_from_slice(&[
        0xBF06_8007, // s_cmp_eq_u32 s7, 0
        0xBF85_000A, // s_cbranch_scc1 past the loop
        0x7E06_0207, // v_mov_b32 v3, s7
        0xBF82_0001, // s_branch head
        0x7E06_0213, // again: v_mov_b32 v3, s19
        0x7E20_0503, // head: v_readfirstlane_b32 s16, v3
        0xBE91_1310, // s_ff1_i32_b32 s17, s16
        0x8F12_1181, // s_lshl_b32 s18, 1, s17
        0x4A0A_0A11, // v_add_nc_u32 v5, s17, v5 (every lane, whatever its own list)
        0x8913_1012, // s_xor_b32 s19, s18, s16
        0xBF06_1210, // s_cmp_eq_u32 s16, s18
        0xBF84_FFF8, // s_cbranch_scc0 again
        0xBEFE_040E, // s_mov_b64 exec, s[14:15]
        0x3410_0082, // v_lshlrev_b32 v8, 2, v0
        0xE070_1000,
        0x8002_0508, // buffer_store_dword v5, v8, s[8:11], 0 offen
    ]);
    native(&words)
}

#[test]
fn a_light_loop_over_the_waves_or_where_every_lane_takes_every_light_is_the_consoles() {
    let native = light_loop();
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let names: Vec<&str> = p.blocks.iter().flat_map(|b| &b.insts).map(|i| i.name()).collect();
    for n in ["s_ff1_i32_b32", "v_readfirstlane_b32", "v_readlane_b32", "s_cbranch_execz", "s_cbranch_scc0"] {
        assert!(names.contains(&n), "{n} in {names:?}");
    }
    // a loop: its last branch goes back
    assert!(p.blocks.iter().enumerate().any(|(b, blk)| blk.exit.successors().iter().any(|&s| s < b)));
    // the barriers it needs are proved to be reached by every thread alike
    let shader = widened(&native).expect("the wave-wide form, proved");
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for s0 in [64u32, 40, 33, 32, 31, 10, 1, 0] {
        let Some(out) = on_the_card(&shader, s0, 64) else { return };
        // the lights of the threads in the branch: 0 ..= (s0 - 1) / 2
        let sum: u32 = if s0 == 0 { 0 } else { (0..=(s0 - 1) / 2).sum() };
        for (t, &x) in out.iter().enumerate() {
            let want = if (t as u32) < s0 { sum } else { 0 };
            assert_eq!(x, want, "s0 = {s0}: thread {t}");
        }
    }
    // Each host wave on its own (the approximate form these programs had) gives the lower
    // half only its own lights: the inputs tell the forms apart.
    let st = crate::structure::structure(&p).expect("structure");
    let res = crate::resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = crate::io::raise(&p, &native).expect("io::raise");
    let c = Container {
        digest: [0; 16],
        version: (1, 0),
        parts: Vec::new(),
        size: 0,
    };
    let was = super::lower::TEST_HOST_WAVE.replace(Some(32));
    let local = super::lower::with_local_waves(|| super::emit_program(&c, &native, &p, &st, &io, &res));
    super::lower::TEST_HOST_WAVE.set(was);
    let (local, _) = local.expect("the per-half form");
    let Some(out) = on_the_card(&local, 33, 64) else { return };
    assert_eq!(out[0], (0..16).sum::<u32>(), "per half, the lower half walks lights 0..15 only");
    assert_eq!(out[32], 16, "and thread 32 its own light only");
    eprintln!("ran on the hardware device: every thread took every light of both halves (per half: not)");
}
