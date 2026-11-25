//! Console wave64 compute programs with LDS on a host of 32-lane waves, in thread groups of
//! one, two and four console waves: each console wave runs as two host waves that meet at
//! group barriers, which every thread of the host group must reach as often as every other.
//! Hand-assembled GFX10 code through the translator's own choice of form ([`super::emit`]),
//! validated by `dxil.dll` when present, and run on the hardware device when it takes waves
//! of 32 (WARP refuses `WaveSize(32)`). Every console thread's result is checked.
//!
//! What a GPU run of a wrong form would do is stand at a barrier until Windows resets the
//! card, so each run is preceded by the checks of the control flow that make it safe.

use std::collections::{HashMap, HashSet};

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, lower, validator};
use crate::dxbc::Container;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::structure::LaneExit;
use crate::{ShaderError, io, ir, resource, structure};

const EXEC: u16 = 126;
const VCC: u16 = 106;
const S_ENDPGM: u32 = 0xBF81_0000;
const S_BARRIER: u32 = 0xBF8A_0000;
const S_WAITCNT_LGKM0: u32 = 0xBF8C_C07F;
const S_CBRANCH_EXECZ: u32 = 0xBF88_0000;
const S_CBRANCH_EXECNZ: u32 = 0xBF89_0000;
const S_BRANCH: u32 = 0xBF82_0000;
const S_CBRANCH_SCC1: u32 = 0xBF85_0000;

/// An inline integer constant (0..=64) as a source operand.
const fn int(n: u16) -> u16 {
    128 + n
}

const fn vgpr(n: u16) -> u16 {
    256 + n
}

/// VOP1 `op vdst, src0`.
const fn vop1(op: u32, vdst: u32, src0: u16) -> u32 {
    0x7E00_0000 | vdst << 17 | op << 9 | src0 as u32
}

/// VOP2 `op vdst, src0, vsrc1`.
const fn vop2(op: u32, vdst: u32, src0: u16, vsrc1: u32) -> u32 {
    op << 25 | vdst << 17 | vsrc1 << 9 | src0 as u32
}

/// VOPC `op vcc (or exec for v_cmpx), src0, vsrc1`.
const fn vopc(op: u32, src0: u16, vsrc1: u32) -> u32 {
    0x7C00_0000 | op << 17 | vsrc1 << 9 | src0 as u32
}

/// VOP3 `op vdst, src0, src1` (no modifiers, no third source).
const fn vop3(op: u32, vdst: u32, src0: u16, src1: u16) -> [u32; 2] {
    [0x35 << 26 | op << 16 | vdst, src0 as u32 | (src1 as u32) << 9]
}

/// SOP1 `op sdst, src0`.
const fn sop1(op: u32, sdst: u16, src0: u16) -> u32 {
    0xBE80_0000 | (sdst as u32) << 16 | op << 8 | src0 as u32
}

/// SOP2 `op sdst, src0, src1`.
const fn sop2(op: u32, sdst: u16, src0: u16, src1: u16) -> u32 {
    0x8000_0000 | op << 23 | (sdst as u32) << 16 | (src1 as u32) << 8 | src0 as u32
}

/// DS `op vdst, addr, data0` at offset 0.
const fn ds(op: u32, vdst: u32, addr: u32, data0: u32) -> [u32; 2] {
    [0x36 << 26 | op << 18, vdst << 24 | data0 << 8 | addr]
}

/// MUBUF `buffer_store_dword vdata, vaddr, s[8:11], 0 offen`.
const fn store_at(vdata: u32, vaddr: u32) -> [u32; 2] {
    [0x38 << 26 | 0x1C << 18 | 1 << 12, 0x80 << 24 | 2 << 16 | vdata << 8 | vaddr]
}

const V_MOV_B32: u32 = 0x01;
const V_LSHRREV_B32: u32 = 0x16;
const V_LSHLREV_B32: u32 = 0x1A;
const V_AND_B32: u32 = 0x1B;
const V_OR_B32: u32 = 0x1C;
const V_XOR_B32: u32 = 0x1D;
const V_ADD_NC_U32: u32 = 0x25;
const V_CMP_LT_U32: u32 = 0xC1;
const V_CMP_GT_U32: u32 = 0xC4;
const V_CMPX_EQ_U32: u32 = 0xD2;
const V_READLANE_B32: u32 = 0x360;
const V_READFIRSTLANE_B32: u32 = 0x02;
const S_MOV_B32: u32 = 0x03;
const S_MOV_B64: u32 = 0x04;
const S_AND_SAVEEXEC_B64: u32 = 0x24;
const S_ADD_U32: u32 = 0x00;
const S_AND_B32: u32 = 0x0E;
const S_AND_B64: u32 = 0x0F;
const S_LSHL_B32: u32 = 0x1E;
const DS_WRITE_B32: u32 = 0x0D;
const DS_READ_B32: u32 = 0x36;

/// Code with branches to labels.
#[derive(Default)]
struct Asm {
    words: Vec<u32>,
    labels: HashMap<&'static str, usize>,
    fixups: Vec<(usize, &'static str)>,
}

impl Asm {
    fn op(&mut self, words: &[u32]) -> &mut Self {
        self.words.extend_from_slice(words);
        self
    }

    fn label(&mut self, name: &'static str) -> &mut Self {
        self.labels.insert(name, self.words.len());
        self
    }

    /// A SOPP branch (`sopp` with simm16 0) to `label`.
    fn branch(&mut self, sopp: u32, label: &'static str) -> &mut Self {
        self.fixups.push((self.words.len(), label));
        self.words.push(sopp);
        self
    }

    fn finish(&mut self) -> Vec<u32> {
        for &(at, label) in &self.fixups {
            let to = self.labels[label] as i32;
            let simm = (to - (at as i32 + 1)) as u16;
            self.words[at] |= u32::from(simm);
        }
        std::mem::take(&mut self.words)
    }
}

/// A wave64 compute program of `threads` threads in x (the thread index in v0) with `lds`
/// bytes of LDS, 4 root constants in s0..s3 and a raw UAV's descriptor in s[8:11], then `body`
/// (which may branch to its end, the `s_endpgm`).
fn native(body: &[u32], threads: u32, lds: u32) -> NativeProgram {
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
            rsrc2: 5 << 1 | lds.div_ceil(512) << 15, // 5 user SGPRs: s0..s4
            threads: [threads, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// The program's earlier stages, as [`super::translate`] runs them.
fn stages(native: &NativeProgram) -> (ir::Program, structure::Structured, io::Io, resource::Resources) {
    let p = crate::spill::build(native).expect("spill::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, native).expect("io::raise");
    (p, st, io, res)
}

/// No container parts: a compute program has no signatures.
fn container() -> Container<'static> {
    Container {
        digest: [0; 16],
        version: (1, 0),
        parts: Vec::new(),
        size: 0,
    }
}

/// `native` translated for a host of 32-lane waves through the translator's cascade of forms
/// ([`super::emit`]), and the wave size the chosen form needs: `Some(32)` when it runs there.
fn translated(native: &NativeProgram) -> Result<(HostShader, Option<u32>), ShaderError> {
    let (p, st, io, res) = stages(native);
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let shader = super::emit(&container(), native, &p, &st, &io, &res);
    // (the wave size of what `emit` gave: a form that still needs 64 lanes declares it)
    let wave = shader.as_ref().ok().map(|s| wave_size(&s.dxil));
    lower::TEST_HOST_WAVE.set(was);
    let shader = shader?;
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    Ok((shader, wave.flatten()))
}

/// The wave size a DXIL container's program declares (`WaveSize`), from its PSV0 part.
fn wave_size(dxil: &[u8]) -> Option<u32> {
    let c = Container::parse(dxil).ok()?;
    let psv = c.part(crate::dxbc::FourCC::PSV0)?.data;
    // runtime info 1 and up: MinimumExpectedWaveLaneCount, MaximumExpectedWaveLaneCount at 16
    // and 20 of the record after its size dword; equal when a wave size is required
    let size = crate::dxbc::u32_at(psv, 0).ok()? as usize;
    let at = |o: usize| crate::dxbc::u32_at(psv, 4 + o).ok();
    (size >= 24).then_some(())?;
    let (min, max) = (at(16)?, at(20)?);
    (min == max && min != 0).then_some(min)
}

/// Runs `shader` with `groups` groups and the root constants s0, s1 on the hardware device,
/// and gives the raw UAV's first `dwords` dwords; None (and a line) without a device that
/// takes it.
fn on_the_card(shader: &HostShader, constants: [u32; 2], dwords: u32) -> Option<Vec<u32>> {
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return None;
    };
    let (root, pso) = match host.compute_pipeline(shader) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("the hardware device does not take this program: {e}; not run");
            return None;
        }
    };
    let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    for u in &shader.user_data {
        if let (RootType::Constants, 0, d @ 0..=1) = (u.root, u.slot, u.dword) {
            ud[u.index as usize] = constants[d as usize];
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

/// The shape of a per-tile reduction (`2da4beb386509b77`): threads at or past s0 leave the
/// program at once (`if (t >= n) return;`). Lane 0 of each console wave adds console lane
/// 32's value to its own (`v_readlane` across the halves) and writes it to the wave's LDS
/// dword behind a skip only it takes; after the title's `s_barrier` every thread reads the
/// next console wave's dword (a wave with no thread left keeps a mark written before the
/// early-out). A skip no lane takes (EXEC and the entry's EXEC) sets s21 to 7 inside, as the
/// title's programs build a sampler behind such a skip. Thread t stores at dword t.
fn tile_reduction(threads: u32) -> NativeProgram {
    let waves = u16::try_from(threads / 64).expect("waves");
    let mut a = Asm::default();
    a.op(&[
        vop2(V_LSHLREV_B32, 1, int(2), 0), // v1 = 4 t (the UAV and LDS address)
        vop2(V_LSHLREV_B32, 2, int(1), 0),
        vop2(V_ADD_NC_U32, 2, vgpr(2), 0),
        vop2(V_ADD_NC_U32, 2, int(1), 2), // v2 = x(t) = 3 t + 1
        sop1(S_MOV_B32, 21, int(5)),
        sop1(S_MOV_B64, 16, EXEC), // the entry's EXEC: every lane
        // LDS dword w = 0xdead0000 | w for each console wave w
        vopc(V_CMP_GT_U32, int(waves), 0),
        sop1(S_AND_SAVEEXEC_B64, 22, VCC),
        vop2(V_OR_B32, 8, 0xFF, 0),
        0xDEAD_0000,
    ])
    .op(&ds(DS_WRITE_B32, 0, 1, 8))
    .op(&[sop1(S_MOV_B64, EXEC, 22), S_WAITCNT_LGKM0, S_BARRIER])
    // the early-out
    .op(&[vopc(V_CMP_GT_U32, 0, 0), sop1(S_AND_SAVEEXEC_B64, 12, VCC)])
    .branch(S_CBRANCH_EXECZ, "end")
    .op(&vop3(V_READLANE_B32, 20, vgpr(2), int(32)))
    // the skip no lane takes
    .op(&[sop1(S_AND_SAVEEXEC_B64, 18, 16)])
    .branch(S_CBRANCH_EXECZ, "skipped")
    .op(&[sop1(S_MOV_B32, 21, int(7))])
    .label("skipped")
    .op(&[sop1(S_MOV_B64, EXEC, 18)])
    // console lane 0 writes x(lane 0) + x(lane 32) to the wave's dword
    .op(&[
        sop1(S_MOV_B64, 14, EXEC),
        vop2(V_AND_B32, 3, int(63), 0),
        vopc(V_CMPX_EQ_U32, int(0), 3),
    ])
    .branch(S_CBRANCH_EXECZ, "join")
    .op(&[vop2(V_ADD_NC_U32, 4, 20, 2), vop2(V_LSHRREV_B32, 5, int(4), 0)])
    .op(&ds(DS_WRITE_B32, 0, 5, 4))
    .label("join")
    .op(&[sop1(S_MOV_B64, EXEC, 14), S_WAITCNT_LGKM0, S_BARRIER])
    // every thread reads the next wave's dword
    .op(&[
        vop2(V_LSHRREV_B32, 6, int(6), 0),
        vop2(V_ADD_NC_U32, 6, int(1), 6),
        vop2(V_AND_B32, 6, int(waves - 1), 6),
        vop2(V_LSHLREV_B32, 6, int(2), 6),
    ])
    .op(&ds(DS_READ_B32, 7, 6, 0))
    .op(&[S_WAITCNT_LGKM0, vop2(V_ADD_NC_U32, 7, vgpr(7), 2), vop2(V_ADD_NC_U32, 7, 21, 7)])
    .op(&store_at(7, 1))
    .label("end");
    native(&a.finish(), threads, 512)
}

/// What the console stores for [`tile_reduction`] with `threads` threads and s0 = `n`.
fn tile_reduction_expected(threads: u32, n: u32) -> Vec<u32> {
    let waves = threads / 64;
    let x = |t: u32| 3 * t + 1;
    let slot = |w: u32| if 64 * w < n { x(64 * w) + x(64 * w + 32) } else { 0xDEAD_0000 | w };
    (0..threads)
        .map(|t| if t < n { slot((t / 64 + 1) % waves).wrapping_add(x(t)).wrapping_add(7) } else { 0 })
        .collect()
}

#[test]
fn a_tile_reduction_in_groups_of_one_two_and_four_console_waves_runs_in_waves_of_32() {
    let mut shaders = Vec::new();
    for threads in [64u32, 128, 256] {
        let native = tile_reduction(threads);
        let (p, st, _, _) = stages(&native);
        // the early-out leaves every block after it to the threads still there: per lane,
        // the LDS accesses and the exchange cannot meet
        let all = lower::all_lane_blocks(&st).expect("all-lane blocks");
        let barrier = |b: usize| p.blocks[b].insts.iter().any(|i| i.name() == "s_barrier");
        let after = (0..p.blocks.len()).filter(|&b| barrier(b)).max().expect("the title's barrier");
        assert!(!all[after], "{threads}: the title's second barrier is behind the early-out");
        // without the early-out (and the skip no lane takes) every block is one every thread
        // of the group runs once, apart from the two skips around code without a barrier
        let dead: HashSet<usize> = (0..p.blocks.len())
            .filter(|&b| matches!(st.exits[b], LaneExit::Branch { when, .. } if when == structure::Bool::FALSE))
            .collect();
        assert_eq!(dead.len(), 1, "{threads}: the skip no lane takes");
        let form = ir::without_early_outs(&p, &dead).expect("a form without the early-out");
        let form_st = structure::structure(&form).expect("structure");
        let group = lower::group_blocks(&form, &form_st, 5).expect("group blocks");
        for (b, block) in form.blocks.iter().enumerate() {
            let meets = block.insts.iter().any(|i| {
                matches!(i.name(), "s_barrier" | "v_readlane_b32" | "ds_read_b32")
            });
            assert!(!meets || group[b], "{threads}: block {b} meets where every thread comes");
        }
        // the form chosen runs in waves of 32
        let (shader, wave) = translated(&native).unwrap_or_else(|e| panic!("{threads}: {e}"));
        assert_eq!(wave, Some(32), "{threads}: the form runs in waves of 32");
        shaders.push((threads, shader));
    }
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (threads, shader) in shaders {
        let mut cases = vec![threads, threads - 1, threads - 31, threads - 33, 33, 32, 31, 1, 0];
        if threads > 64 {
            cases.extend([65, 64, 63, threads - 64 + 1]);
        }
        for n in cases {
            let Some(got) = on_the_card(&shader, [n, 0], threads) else { return };
            let want = tile_reduction_expected(threads, n);
            for t in 0..threads as usize {
                assert_eq!(got[t], want[t], "{threads} threads, n = {n}: thread {t}");
            }
        }
        eprintln!("ran on the hardware device: {threads} threads, every thread's result");
    }
}

/// A loop each lane leaves on its own (`s_cbranch_execnz` closing it after `s_and_b64 exec,
/// exec, vcc`), with an LDS write and a read in the block that closes it, as in the particle
/// light-atlas programs (`2cc4c197ee29e291` at 0x470). Thread t runs l(t) = (t & 3) + 1 +
/// (t >> 5) iterations; in iteration i it writes (i << 10) | t to LDS dword t and reads dword
/// t ^ 32 – the other half of the console wave – which holds that lane's value of this
/// iteration, or of its last one once it has left. Thread t stores the sum of what it read.
/// `jump_closed`: the loop's test leaves it (`s_cbranch_execz` past it) and a plain jump goes
/// round, as the compiler rotates loops.
fn loop_with_lds(threads: u32, jump_closed: bool) -> NativeProgram {
    let mut a = Asm::default();
    a.op(&[
        vop2(V_LSHLREV_B32, 1, int(2), 0), // v1 = 4 t
        vop2(V_AND_B32, 5, int(3), 0),
        vop2(V_LSHRREV_B32, 6, int(5), 0),
        vop2(V_ADD_NC_U32, 5, vgpr(5), 6),
        vop2(V_ADD_NC_U32, 5, int(1), 5), // v5 = l(t)
        vop1(V_MOV_B32, 2, int(0)),       // v2 = the sum
        vop2(V_XOR_B32, 8, int(32), 0),
        vop2(V_LSHLREV_B32, 8, int(2), 8), // v8 = 4 (t ^ 32)
        sop1(S_MOV_B32, 20, int(0)),       // s20 = i
        sop1(S_MOV_B64, 14, EXEC),
    ])
    .label("loop")
    .op(&[
        sop2(S_ADD_U32, 20, 20, int(1)),
        sop2(S_LSHL_B32, 21, 20, int(10)),
        vop2(V_OR_B32, 9, 21, 0),
    ])
    .op(&ds(DS_WRITE_B32, 0, 1, 9))
    .op(&ds(DS_READ_B32, 10, 8, 0))
    .op(&[
        S_WAITCNT_LGKM0,
        vop2(V_ADD_NC_U32, 2, vgpr(2), 10),
        vopc(V_CMP_LT_U32, 20, 5),
        sop2(S_AND_B64, EXEC, EXEC, VCC),
    ]);
    if jump_closed {
        a.branch(S_CBRANCH_EXECZ, "done").branch(S_BRANCH, "loop").label("done");
    } else {
        a.branch(S_CBRANCH_EXECNZ, "loop");
    }
    a.op(&[sop1(S_MOV_B64, EXEC, 14)]).op(&store_at(2, 1));
    native(&a.finish(), threads, 512)
}

fn loop_with_lds_expected(threads: u32) -> Vec<u32> {
    let l = |t: u32| (t & 3) + 1 + (t >> 5 & 1);
    (0..threads)
        .map(|t| {
            let other = t ^ 32;
            (1..=l(t)).map(|i| i.min(l(other)) << 10 | other).sum()
        })
        .collect()
}

#[test]
fn a_loop_left_per_lane_holds_no_barrier_unless_the_wave_leaves_it_together() {
    let native = loop_with_lds(64, false);
    let (p, st, _, _) = stages(&native);
    // The block that closes the loop runs again only in the lanes that stayed: not a block
    // every lane runs. (It was one: its barriers then stood in a loop the lanes left one by
    // one, while those that had left waited at the next barrier after it.)
    let close = (0..p.blocks.len())
        .find(|&b| p.blocks[b].insts.last().is_some_and(|i| i.name() == "s_cbranch_execnz"))
        .expect("the loop's branch");
    assert!(p.blocks[close].insts.iter().any(|i| i.name() == "ds_write_b32"), "one block");
    let all = lower::all_lane_blocks(&st).expect("all-lane blocks");
    assert!(!all[close], "the loop's own block is not one every lane runs");
    // the cascade's form: the wave-wide one (unless `VICTORY_WAVE_WIDE=0`; per lane the
    // program keeps 64-lane waves)
    let (_, wave) = translated(&native).expect("translates");
    let wide_off = std::env::var_os("VICTORY_WAVE_WIDE").is_some_and(|v| v == "0");
    assert_eq!(wave, Some(if wide_off { 64 } else { 32 }));
    // wave-wide, as the console runs it: the wave goes round while some lane is left
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let wide = super::widen(&container(), &native, &p, false, true);
    lower::TEST_HOST_WAVE.set(was);
    let (shader, wave) = wide.expect("the wave-wide form");
    assert_eq!(wave, Some(32));
    let st = structure::structure_wide(&p, &HashSet::from([close])).expect("structure");
    let all = lower::all_lane_blocks(&st).expect("all-lane blocks");
    assert!(all[close] && (0..p.blocks.len()).all(|b| all[b]), "wave-wide, every lane runs every block");
    assert!(matches!(st.exits[close], LaneExit::Branch { .. }));
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    // In a group of two console waves their loops may end apart: no wave-wide form.
    let native = loop_with_lds(128, false);
    let (p, _, _, _) = stages(&native);
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let wide = super::widen(&container(), &native, &p, false, true);
    lower::TEST_HOST_WAVE.set(was);
    assert!(
        matches!(&wide, Err(ShaderError::Unsupported { what, .. }) if what.contains("several console waves")),
        "{:?}",
        wide.as_ref().err()
    );
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(got) = on_the_card(&shader, [0, 0], 64) else { return };
    let want = loop_with_lds_expected(64);
    for t in 0..64 {
        assert_eq!(got[t], want[t], "thread {t}");
    }
    eprintln!("ran on the hardware device: every thread's sum of the other half's values");
}

/// A group of two console waves; each wave reads s0 or its own lane 0's v0 + s0 as a scalar
/// (`v_readfirstlane`, a different number in each wave) and branches on it around an LDS
/// access: the first branch is one way for the whole group, the second is not – unless one of
/// the title's barriers stands behind it too, which the title only does where every wave of
/// the group goes the same way.
#[test]
fn a_branch_on_a_scalar_from_the_lanes_parts_the_console_waves_of_a_group() {
    for (first_lane, title_barrier, parts) in [(false, false, false), (true, false, true), (true, true, false)] {
        let mut a = Asm::default();
        a.op(&[vop2(V_LSHLREV_B32, 1, int(2), 0)]);
        if first_lane {
            a.op(&[vop2(V_ADD_NC_U32, 3, 0, 0), vop1(V_READFIRSTLANE_B32, 20, vgpr(3))]);
        } else {
            a.op(&[sop1(S_MOV_B32, 20, 0)]);
        }
        a.op(&[0xBF06_8014]) // s_cmp_eq_u32 s20, 0
            .branch(0xBF85_0000, "past") // s_cbranch_scc1
            .op(&ds(DS_WRITE_B32, 0, 1, 0));
        if title_barrier {
            a.op(&[S_WAITCNT_LGKM0, S_BARRIER]);
        }
        a.label("past")
            .op(&[S_WAITCNT_LGKM0])
            .op(&ds(DS_READ_B32, 7, 1, 0))
            .op(&[S_WAITCNT_LGKM0])
            .op(&store_at(7, 1));
        let native = native(&a.finish(), 128, 512);
        let (p, st, _, _) = stages(&native);
        let write = (0..p.blocks.len())
            .find(|&b| p.blocks[b].insts.iter().any(|i| i.name() == "ds_write_b32"))
            .expect("the write");
        let all = lower::all_lane_blocks(&st).expect("all-lane blocks");
        assert!(all[write], "for one console wave the branch is uniform either way");
        let group = lower::group_blocks(&p, &st, 5).expect("group blocks");
        assert_eq!(!group[write], parts, "first lane {first_lane}, the title's barrier {title_barrier}");
    }
}


/// A loop each lane leaves on its own, with two ways round (a branch on a scalar, then a plain
/// jump), and an exchange through LDS after it: two 64-thread light programs of the first
/// room have such a loop (`55679a0547649d0b` at 0x1dd0). Thread t goes round l(t) = (t & 3) +
/// 1 + (t >> 5) times adding t to its sum, then writes the sum to LDS dword t, reads dword
/// t ^ 32 and stores that.
/// The branch back tests the iteration limit where it stands; the jump had no exit to take
/// and left the program, so the barrier of the exchange was not proved to be reached by every
/// thread, every form with barriers was refused and the programs kept 64-lane waves, which
/// the host refuses. The exit both ways round pass now tests the limit for the jump
/// ([`super::lower::limit`]).
#[test]
fn a_loop_with_a_jump_and_a_branch_back_is_left_at_the_limit_by_its_own_exit() {
    let mut a = Asm::default();
    a.op(&[
        vop2(V_LSHLREV_B32, 1, int(2), 0), // v1 = 4 t
        vop2(V_AND_B32, 5, int(3), 0),
        vop2(V_LSHRREV_B32, 6, int(5), 0),
        vop2(V_ADD_NC_U32, 5, vgpr(5), 6),
        vop2(V_ADD_NC_U32, 5, int(1), 5), // v5 = l(t)
        vop1(V_MOV_B32, 2, int(0)),       // v2 = the sum
        vop2(V_XOR_B32, 8, int(32), 0),
        vop2(V_LSHLREV_B32, 8, int(2), 8), // v8 = 4 (t ^ 32)
        sop1(S_MOV_B32, 20, int(0)),       // s20 = i
        sop1(S_MOV_B64, 14, EXEC),
    ])
    .label("loop")
    .op(&[
        sop2(S_ADD_U32, 20, 20, int(1)),
        vop2(V_ADD_NC_U32, 2, vgpr(2), 0),
        vopc(V_CMP_LT_U32, 20, 5),
        sop2(S_AND_B64, EXEC, EXEC, VCC),
    ])
    .branch(S_CBRANCH_EXECZ, "done")
    .op(&[sop2(S_AND_B32, 22, 20, int(1))])
    .branch(S_CBRANCH_SCC1, "loop")
    .branch(S_BRANCH, "loop")
    .label("done")
    .op(&[sop1(S_MOV_B64, EXEC, 14)])
    .op(&ds(DS_WRITE_B32, 0, 1, 2))
    .op(&ds(DS_READ_B32, 10, 8, 0))
    .op(&[S_WAITCNT_LGKM0])
    .op(&store_at(10, 1));
    let native = native(&a.finish(), 64, 512);
    let (p, _, _, _) = stages(&native);
    let last = |name: &str| p.blocks.iter().any(|b| b.insts.last().is_some_and(|i| i.name() == name));
    assert!(last("s_branch") && last("s_cbranch_scc1"), "a jump and a branch back");
    super::bitcode::converge::ask();
    let (shader, wave) = translated(&native).expect("translates");
    assert_eq!(wave, Some(32));
    assert_eq!(super::bitcode::converge::take(), Some(Ok(())), "every thread reaches the barriers alike");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(got) = on_the_card(&shader, [0, 0], 64) else { return };
    for t in 0..64u32 {
        let o = t ^ 32;
        assert_eq!(got[t as usize], ((o & 3) + 1 + (o >> 5)) * o, "thread {t}");
    }
    eprintln!("ran on the hardware device: the loop with two ways round, every thread's value");
}

/// The loop of [`loop_with_lds`] closed by a plain jump, its test leaving it in the middle:
/// the iteration limit is tested at that exit ([`super::lower::limit`]), so a thread held at
/// the limit leaves by the loop's own exit instead of the program, and the barriers after the
/// loop are proved to be reached by every thread (`bitcode::converge`); the wave-wide form is
/// kept. On the card: every thread's sum, as for the branch-closed loop.
#[test]
fn a_loop_closed_by_a_jump_is_left_at_the_limit_by_its_own_exit() {
    let native = loop_with_lds(64, true);
    let (p, _, _, _) = stages(&native);
    assert!(p.blocks.iter().any(|b| b.insts.last().is_some_and(|i| i.name() == "s_branch")), "a jump back");
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let wide = super::widen(&container(), &native, &p, false, true);
    lower::TEST_HOST_WAVE.set(was);
    let (shader, wave) = wide.expect("the wave-wide form, proved");
    assert_eq!(wave, Some(32));
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(got) = on_the_card(&shader, [0, 0], 64) else { return };
    let want = loop_with_lds_expected(64);
    for t in 0..64 {
        assert_eq!(got[t], want[t], "thread {t}");
    }
    eprintln!("ran on the hardware device: the jump-closed loop, every thread's sum");
}
