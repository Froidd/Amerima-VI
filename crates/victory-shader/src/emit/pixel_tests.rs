//! Pixel programs built from hand-written console code, translated, validated by `dxil.dll`
//! when present and drawn on the hardware adapter behind a vertex shader of ours that passes
//! position and TEXCOORD0 through ([`pixel`], [`draw_full`]); then a test of what a lane that
//! leaves without its final export does (`lower/exports.rs`).

use super::bitcode::{Attr, Term};
use super::container::{self, SigElement};
use super::host::{Draw, Host};
use super::shader::Shader;
use super::{HostShader, emit, validator};
use crate::dxbc::{Container, FourCC};
use crate::native::{HwStage, NativeProgram, PsInput, StageIo};
use crate::{io, ir, resource, structure};

/// A signature element of `name`, system value `kind`, in register `row`, four channels.
pub(super) fn element(name: &str, kind: u8, row: u32, interp: u8, usage: u8) -> SigElement {
    SigElement { name: name.into(), index: 0, kind, comp: 9, interp, row: Some(row), col: 0, cols: 4, usage, half: false }
}

/// A vertex shader of ours: POSITION to SV_Position and TEXCOORD0 through (8 floats a vertex).
pub(super) fn vertex_shader() -> HostShader {
    let mut vs = Shader::new(false);
    vs.inputs = vec![element("POSITION", 0, 0, 0, 15), element("TEXCOORD", 0, 1, 0, 15)];
    vs.outputs = vec![element("SV_Position", 3, 0, 4, 15), element("TEXCOORD", 0, 1, 2, 15)];
    let b = vs.entry;
    for id in 0..2 {
        for col in 0..4 {
            let args = [vs.m.i32(id), vs.m.i32(0), vs.m.i8(col), vs.m.undef(vs.t.i32)];
            let v = vs.op(b, "loadInput.f32", Attr::ReadNone, vs.t.f32, 4, &args);
            let args = [vs.m.i32(id), vs.m.i32(0), vs.m.i8(col), v];
            vs.op(b, "storeOutput.f32", Attr::NoUnwind, vs.t.void, 5, &args);
        }
    }
    vs.m.terminate(b, Term::Ret);
    HostShader {
        stage: HwStage::Vs,
        dxil: vs.finish(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        approximate: false,
    }
}

/// The console pixel program `words` with `SPI_PS_INPUT_ADDR` `input_addr`, attribute
/// `inputs`, input signature `isg1` and SV_Target 0 as its output, translated.
pub(super) fn pixel(words: &[u32], input_addr: u32, inputs: Vec<PsInput>, isg1: &[SigElement]) -> HostShader {
    let native = NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 8,
        layout: vec![],
        used: vec![],
        io: StageIo::Ps { inputs, input_addr, db_shader_control: 0, patches: vec![] },
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let isg1 = container::signature(isg1, true);
    let osg1 = container::signature(&[element("SV_Target", 16, 0, 0, 15)], false);
    let bytes = crate::dxbc::build(&[(FourCC::ISG1, &isg1), (FourCC::OSG1, &osg1)]);
    let c = Container::parse(&bytes).unwrap();
    let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, None).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let st = structure::structure(&p).unwrap();
    emit(&c, &native, &p, &st, &io, &res).expect("translate")
}

/// Validates `ps` where `dxil.dll` is, and draws one triangle over the whole `size` target
/// with it, TEXCOORD0 of the three corners `texcoords`; the texels, or None without a device.
pub(super) fn draw_full(ps: &HostShader, size: (u32, u32), texcoords: [f32; 3]) -> Option<Vec<[f32; 4]>> {
    let vs = vertex_shader();
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut vs.dxil.clone()).unwrap();
        v.validate(&mut ps.dxil.clone()).expect("DXIL validation failed");
    }
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; skipped");
        return None;
    };
    let (root, pso) = host.pipeline(&vs, ps).unwrap_or_else(|e| panic!("pipeline: {e}"));
    let corners = [(-1.0f32, -1.0f32), (3.0, -1.0), (-1.0, 3.0)];
    let vertices: Vec<f32> = corners
        .iter()
        .zip(texcoords)
        .flat_map(|(&(x, y), t)| [x, y, 0.5, 1.0, t, 0.0, 0.0, 1.0])
        .collect();
    let d = Draw { roots: Vec::new(), textures: &[], samplers: &[], vertices: &vertices, stride: 32, size, mesh_groups: 0 };
    Some(host.draw(&root, &pso, &d).unwrap())
}

/// One path exports (`exp mrt0 ... done vm`), another skips the export (`s_cbranch_execz` over
/// it, where no lane of a wave has SV_Position.x > 4) to the shared `s_endpgm`: only the lanes
/// that did not export are discarded; with `VICTORY_EXPORT_JOINS=0` (one boolean a block, as
/// before) the join discarded every lane, those that exported too (upstream #1473).
#[test]
fn a_join_of_exporting_and_killed_paths_discards_only_the_killed_lanes() {
    use super::lower::exports::TEST_JOINS;
    let words = [
        0x7C22_00F6u32, // v_cmpx_lt_f32 exec, 4.0, v0 (SV_Position.x > 4.0)
        0xBF88_0005,    // s_cbranch_execz -> s_endpgm
        0x7E02_02F2,    // v_mov_b32 v1, 1.0
        0x7E04_02F0,    // v_mov_b32 v2, 0.5
        0x7E06_0280,    // v_mov_b32 v3, 0
        0xF800_180F,
        0x0103_0201,    // exp mrt0, v1, v2, v3, v1 done vm
        0xBF81_0000,    // s_endpgm
    ];
    let isg1 = [element("SV_Position", 3, 0, 4, 1)];
    TEST_JOINS.set(Some(false));
    let before = pixel(&words, 1 << 8, vec![], &isg1);
    TEST_JOINS.set(Some(true));
    let ps = pixel(&words, 1 << 8, vec![], &isg1);
    TEST_JOINS.set(None);
    assert_ne!(before.dxil, ps.dxil, "the join is told apart");
    let Some(texels) = draw_full(&ps, (16, 16), [0.0; 3]) else { return };
    for (i, t) in texels.iter().enumerate() {
        let x = i % 16;
        let want = if x >= 4 { [1.0, 0.5, 0.0, 1.0] } else { [0.0; 4] };
        assert_eq!(*t, want, "pixel ({x}, {})", i / 16);
    }
    if let Some(old) = draw_full(&before, (16, 16), [0.0; 3]) {
        let lost = old.iter().enumerate().filter(|(i, t)| i % 16 >= 4 && **t == [0.0; 4]).count();
        eprintln!("with VICTORY_EXPORT_JOINS=0: {lost} of {} exporting pixels lost", 12 * 16);
    }
    eprintln!("ran on the hardware device");
}
