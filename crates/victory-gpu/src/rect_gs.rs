//! Rectangle lists drawn with a geometry shader: each triangle of three
//! rectangle corners `(v0, v1, v2)` goes out as `(v0, v1, v2)` and
//! `(v0, v2, v3)`, the fourth corner `v0 + v2 - v1` of every output (as
//! [`crate::primitive::expand_rects`] does on the CPU from vertex inputs,
//! here from the vertex shader's outputs, as the console's hardware does).
//! Unlike the CPU expansion this needs no vertex count when the draw is
//! recorded, so indirect draws of rectangles run too (tiled lighting).
//!
//! The shader is HLSL made from the vertex shader's output signature and
//! compiled with DXC; it is used only when its input and output signatures
//! come out row for row as the vertex shader's, so the pixel shader links
//! to it as it did to the vertex shader.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use victory_shader::{Container, FourCC};

/// One row of an `OSG1`/`ISG1` part.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Element {
    name: String,
    index: u32,
    /// `D3D_NAME`: 0 arbitrary, 1 position.
    system: u32,
    /// `D3D_REGISTER_COMPONENT_TYPE`: 1 uint, 2 sint, 3 float.
    comp: u32,
    register: u32,
    mask: u8,
}

/// The stream-0 rows of signature part `fourcc` of `dxil`.
fn signature(dxil: &[u8], fourcc: FourCC) -> Option<Vec<Element>> {
    let c = Container::parse(dxil).ok()?;
    let part = c.part(fourcc)?.data;
    let u32_at = |at: usize| -> Option<u32> {
        part.get(at..at + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap_or_default()))
    };
    let count = u32_at(0)? as usize;
    let base = u32_at(4)? as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let at = base + 32 * i;
        if u32_at(at)? != 0 || u32_at(at + 28)? != 0 {
            // Another stream, or a minimum-precision row.
            return None;
        }
        let name_at = u32_at(at + 4)? as usize;
        let name = part
            .get(name_at..)?
            .split(|&b| b == 0)
            .next()
            .map(|n| String::from_utf8_lossy(n).into_owned())?;
        out.push(Element {
            name,
            index: u32_at(at + 8)?,
            system: u32_at(at + 12)?,
            comp: u32_at(at + 16)?,
            register: u32_at(at + 20)?,
            mask: *part.get(at + 24)?,
        });
    }
    Some(out)
}

/// The geometry shader for a vertex shader with these outputs, if HLSL
/// can declare them as they are: arbitrary rows and the position, each in
/// a register of its own from component x, in register order.
fn source(outputs: &[Element]) -> Option<String> {
    let mut fields = String::new();
    let mut corner = String::new();
    let mut last = None;
    for (n, e) in outputs.iter().enumerate() {
        if !matches!(e.system, 0 | 1) || last.is_some_and(|r| e.register <= r) {
            return None;
        }
        last = Some(e.register);
        let width = match e.mask {
            0b0001 => 1,
            0b0011 => 2,
            0b0111 => 3,
            0b1111 => 4,
            _ => return None,
        };
        let ty = match e.comp {
            1 => "uint",
            2 => "int",
            3 => "float",
            _ => return None,
        };
        let semantic = if e.system == 1 {
            "SV_Position".to_owned()
        } else {
            format!("{}{}", e.name, e.index)
        };
        let ty = if width == 1 {
            ty.to_owned()
        } else {
            format!("{ty}{width}")
        };
        fields.push_str(&format!("    {ty} e{n} : {semantic};\n"));
        // Integers are not interpolated: the first corner's.
        if e.comp == 3 {
            corner.push_str(&format!(
                "    d.e{n} = v[0].e{n} + v[2].e{n} - v[1].e{n};\n"
            ));
        }
    }
    Some(format!(
        "struct V {{\n{fields}}};\n\
         [maxvertexcount(6)]\n\
         void main(triangle V v[3], inout TriangleStream<V> o) {{\n\
         \x20   o.Append(v[0]); o.Append(v[1]); o.Append(v[2]);\n\
         \x20   o.RestartStrip();\n\
         \x20   V d = v[0];\n{corner}\
         \x20   o.Append(v[0]); o.Append(v[2]); o.Append(d);\n\
         }}\n"
    ))
}

/// The rectangle geometry shader for vertex shader `vs` (DXIL), made once
/// per vertex shader; none if its outputs cannot be declared as they are,
/// DXC is missing, or the result does not match them row for row.
pub(crate) fn for_vs(vs: &[u8]) -> Option<Arc<Vec<u8>>> {
    /// Per vertex shader: its geometry shader, or none.
    type Made = HashMap<blake3::Hash, Option<Arc<Vec<u8>>>>;
    static MADE: Mutex<Option<Made>> = Mutex::new(None);
    let key = blake3::hash(vs);
    if let Some(made) = MADE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .get(&key)
    {
        return made.clone();
    }
    let made = make(vs).map(Arc::new);
    MADE.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(key, made.clone());
    made
}

fn make(vs: &[u8]) -> Option<Vec<u8>> {
    let outputs = signature(vs, FourCC::OSG1)?;
    let Some(text) = source(&outputs) else {
        tracing::warn!(
            ?outputs,
            "rectangles: no geometry shader for these vertex outputs"
        );
        return None;
    };
    let gs = crate::indirect::dxc_compile_as(&text, windows::core::w!("gs_6_0"))
        .inspect_err(
            |e| tracing::warn!(error = %e, "rectangles: the geometry shader did not compile"),
        )
        .ok()?;
    let same = |fourcc| signature(&gs, fourcc).as_deref() == Some(&outputs[..]);
    if !(same(FourCC::ISG1) && same(FourCC::OSG1)) {
        tracing::warn!(
            ?outputs,
            inputs = ?signature(&gs, FourCC::ISG1),
            "rectangles: the geometry shader's signatures differ from the vertex shader's"
        );
        return None;
    }
    tracing::info!(rows = outputs.len(), "rectangles: geometry shader made");
    Some(gs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(name: &str, system: u32, comp: u32, register: u32, mask: u8) -> Element {
        Element {
            name: name.into(),
            index: 0,
            system,
            comp,
            register,
            mask,
        }
    }

    #[test]
    fn the_fourth_corner_is_extrapolated_for_floats_only() {
        let text = source(&[
            element("SV_Position", 1, 3, 0, 0b1111),
            element("TEXCOORD", 0, 3, 1, 0b0011),
            element("TEXCOORD", 0, 1, 2, 0b0001),
        ])
        .expect("declarable");
        assert!(text.contains("float4 e0 : SV_Position;"));
        assert!(text.contains("float2 e1 : TEXCOORD0;"));
        assert!(text.contains("uint e2 : TEXCOORD0;"));
        assert!(text.contains("d.e0 = v[0].e0 + v[2].e0 - v[1].e0;"));
        assert!(text.contains("d.e1 = v[0].e1 + v[2].e1 - v[1].e1;"));
        assert!(!text.contains("d.e2 ="));
    }

    #[test]
    fn packed_or_offset_rows_are_not_declared() {
        // Two elements sharing a register, and one starting at y.
        let shared = [
            element("SV_Position", 1, 3, 0, 0b1111),
            element("TEXCOORD", 0, 3, 1, 0b0011),
            element("TEXCOORD", 0, 3, 1, 0b1100),
        ];
        assert!(source(&shared).is_none());
        let offset = [element("TEXCOORD", 0, 3, 0, 0b0110)];
        assert!(source(&offset).is_none());
        let clip = [element("SV_ClipDistance", 2, 3, 0, 0b0001)];
        assert!(source(&clip).is_none());
    }

    /// The made shader's signatures equal the vertex shader's (needs DXC).
    #[test]
    fn a_position_and_texcoord_shader_compiles_with_matching_signatures() {
        let outputs = [
            element("SV_Position", 1, 3, 0, 0b1111),
            element("TEXCOORD", 0, 3, 1, 0b0011),
        ];
        let text = source(&outputs).expect("declarable");
        let Ok(gs) = crate::indirect::dxc_compile_as(&text, windows::core::w!("gs_6_0")) else {
            eprintln!("no DXC; skipped");
            return;
        };
        assert_eq!(signature(&gs, FourCC::ISG1).as_deref(), Some(&outputs[..]));
        assert_eq!(signature(&gs, FourCC::OSG1).as_deref(), Some(&outputs[..]));
    }
}
