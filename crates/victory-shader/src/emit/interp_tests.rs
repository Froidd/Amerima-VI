//! A first half of an interpolation read as a number: a pixel program keeps
//! `v_interp_p1_f32`'s result (P0 + i P10) for other arithmetic before the second half
//! completes the pair. Translated, validated by `dxil.dll` when present, and drawn on the
//! hardware adapter behind a vertex shader of ours; checked texel by texel against the
//! vertex values and the pixel's own barycentrics.

use super::bitcode::{Attr, Term};
use super::container::{self, SigElement};
use super::host::{Draw, Host};
use super::shader::Shader;
use super::{HostShader, emit, validator};
use crate::dxbc::{Container, FourCC};
use crate::native::{HwStage, NativeProgram, PsInput, StageIo, Usage};
use crate::{io, ir, resource, structure};

fn element(name: &str, kind: u8, row: u32, interp: u8, usage: u8) -> SigElement {
    SigElement {
        name: name.into(),
        index: 0,
        kind,
        comp: 9,
        interp,
        row: Some(row),
        col: 0,
        cols: 4,
        usage,
        half: false,
    }
}

/// A vertex shader of ours: position and TEXCOORD0 through.
fn vertex_shader() -> HostShader {
    let position = element("SV_Position", 3, 0, 4, 15);
    let coord = element("TEXCOORD", 0, 1, 2, 15);
    let mut vs = Shader::new(false);
    vs.inputs = vec![
        element("POSITION", 0, 0, 0, 15),
        SigElement {
            interp: 0,
            ..coord.clone()
        },
    ];
    vs.outputs = vec![position, coord];
    let b = vs.entry;
    for id in 0..2 {
        for col in 0..4 {
            let args = [
                vs.m.i32(id),
                vs.m.i32(0),
                vs.m.i8(col),
                vs.m.undef(vs.t.i32),
            ];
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

/// A console pixel program with perspective-centre i and j in v0 and v1 and TEXCOORD0
/// (attr 0) in row 1.
fn pixel_shader(words: &[u32]) -> HostShader {
    let native = NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 8,
        layout: vec![],
        used: vec![],
        io: StageIo::Ps {
            inputs: vec![PsInput {
                usage: Usage::Generic,
                row: 1,
                mask: 0b1111,
                attr: 0,
                flat: false,
                fp16: false,
                pack2: false,
                row2: 1,
            }],
            input_addr: 1 << 1, // PERSP_CENTER
            db_shader_control: 0,
            patches: vec![],
        },
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let isg1 = container::signature(&[element("TEXCOORD", 0, 1, 0, 0)], true);
    let osg1 = container::signature(&[element("SV_Target", 16, 0, 0, 15)], false);
    let bytes = crate::dxbc::build(&[(FourCC::ISG1, &isg1), (FourCC::OSG1, &osg1)]);
    let c = Container::parse(&bytes).unwrap();
    let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, None).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let st = structure::structure(&p).unwrap();
    emit(&c, &native, &p, &st, &io, &res).expect("translate")
}

#[test]
fn a_first_half_read_as_a_number_is_p0_plus_i_p10() {
    let ps = pixel_shader(&[
        0xC808_0000, // v_interp_p1_f32 v2, v0, attr0.x
        0x7E06_0302, // v_mov_b32 v3, v2 (the first half as a number)
        0xC809_0001, // v_interp_p2_f32 v2, v1, attr0.x
        0xF800_180F,
        0x0100_0302, // exp mrt0, v2, v3, v0, v1 done vm
        0xBF81_0000,
    ]);
    let vs = vertex_shader();
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut vs.dxil.clone()).unwrap();
        v.validate(&mut ps.dxil.clone())
            .expect("DXIL validation failed");
    }
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; skipped");
        return;
    };
    let (root, pso) = host
        .pipeline(&vs, &ps)
        .unwrap_or_else(|e| panic!("pipeline: {e}"));
    // TEXCOORD0.x of the three vertices, apart enough that i and j tell them apart
    let values = [3.0f32, 11.0, -5.0];
    let corners = [
        (-1.0f32, -1.0f32, 1.0f32),
        (3.0, -1.0, 2.0),
        (-1.0, 3.0, 4.0),
    ];
    let vertices: Vec<f32> = corners
        .iter()
        .zip(values)
        .flat_map(|(&(x, y, w), t)| [x * w, y * w, 0.5 * w, w, t, 0.0, 0.0, 1.0])
        .collect();
    let d = Draw {
        roots: Vec::new(),
        textures: &[],
        samplers: &[],
        vertices: &vertices,
        stride: 32,
        size: (8, 8),
        mesh_groups: 0,
    };
    let texels = host.draw(&root, &pso, &d).unwrap();
    let [p0, p1, p2] = values;
    for (n, &[whole, first, i, j]) in texels.iter().enumerate() {
        assert!(i > 0.0 && j > 0.0 && i + j < 1.0, "texel {n}: i {i}, j {j}");
        let want_first = p0 + i * (p1 - p0);
        let want_whole = want_first + j * (p2 - p0);
        assert!(
            (first - want_first).abs() < 1e-4,
            "texel {n}: first half {first}, want {want_first}"
        );
        assert!(
            (whole - want_whole).abs() < 1e-4,
            "texel {n}: {whole}, want {want_whole}"
        );
    }
    eprintln!("ran on the hardware device");
}
