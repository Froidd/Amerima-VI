//! Unordered access twins of depth targets with stencil (host
//! `D24_UNORM_S8_UINT`, which the console's D16S8 and D24S8 become, and
//! `D32_FLOAT_S8X24_UINT`). D3D12 gives a depth target no unordered access,
//! so translated shaders write such a target's twin instead (see
//! [`crate::resource::HostTexture::twin`]); for depth targets without
//! stencil the two are copies of one another, but a depth plane next to a
//! stencil plane copies to no color texture. These twins are `R32_FLOAT`,
//! as the shaders write depth (floats, through typed views), and go to and
//! from the depth plane through a buffer in its copy layout: 32-bit floats
//! as they are for D32S8, and for D24S8 24-bit unorms, converted in place
//! by a compute shader.
//!
//! shortcut: mip 0 of array slice 0 only (depth targets have one).

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::{HostList, host, transition};

/// The twin's format.
pub(crate) const TWIN_FORMAT: u32 = 41; // R32_FLOAT

/// Whether a host depth format (typed or typeless) has stencil and so a
/// planar twin.
pub(crate) fn planar(format: u32) -> bool {
    matches!(crate::resource::family(format), 19 | 44)
}

/// The buffer a depth plane and its twin go through.
pub(crate) struct Staging {
    buffer: ID3D12Resource,
    /// Plane 0 of the depth target and the twin, both at offset 0 with one
    /// row pitch.
    depth: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    twin: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    /// 24-bit unorm depth (D24S8), converted; else 32-bit floats.
    unorm24: bool,
    /// 32-bit words in the buffer.
    words: u32,
}

// SAFETY: D3D12 objects are free-threaded; the footprints are plain data.
unsafe impl Send for Staging {}
// SAFETY: as above.
unsafe impl Sync for Staging {}

fn footprint(
    device: &ID3D12Device,
    desc: &D3D12_RESOURCE_DESC,
) -> (D3D12_PLACED_SUBRESOURCE_FOOTPRINT, u64) {
    let mut f = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let mut total = 0u64;
    // SAFETY: out pointers of ours, one subresource.
    unsafe {
        device.GetCopyableFootprints(desc, 0, 1, 0, Some(&mut f), None, None, Some(&mut total));
    }
    (f, total)
}

/// A planar twin for host depth target `depth`, and the buffer between the
/// two; none for other formats, more than one mip or slice, or when the
/// host refuses.
pub(crate) fn make(depth: &ID3D12Resource) -> Option<(ID3D12Resource, Staging)> {
    let host = host()?;
    // SAFETY: a live resource.
    let d = unsafe { depth.GetDesc() };
    let format = d.Format.0 as u32;
    if !planar(format)
        || d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || d.SampleDesc.Count > 1
        || d.MipLevels != 1
        || d.DepthOrArraySize != 1
    {
        return None;
    }
    let mut t = d;
    t.Format = DXGI_FORMAT(TWIN_FORMAT as i32);
    t.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    let (depth_print, size) = footprint(&host.device, &d);
    if depth_print.Offset != 0 {
        return None;
    }
    // The twin's copies use the depth plane's row pitch (D32S8's is that
    // of 8-byte texels): one buffer layout for both.
    let mut twin_print = depth_print;
    twin_print.Footprint.Format = DXGI_FORMAT(TWIN_FORMAT as i32);
    let default = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let mut twin: Option<ID3D12Resource> = None;
    let mut buffer: Option<ID3D12Resource> = None;
    let buffer_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    // SAFETY: legal descriptions; the out pointers are ours.
    let made = unsafe {
        host.device
            .CreateCommittedResource(
                &default,
                D3D12_HEAP_FLAG_NONE,
                &t,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut twin,
            )
            .and_then(|()| {
                host.device.CreateCommittedResource(
                    &default,
                    D3D12_HEAP_FLAG_NONE,
                    &buffer_desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut buffer,
                )
            })
    };
    if let Err(e) = made {
        tracing::warn!(error = %e, "no planar twin");
        return None;
    }
    let unorm24 = crate::resource::family(format) == 44;
    if unorm24 && converter().is_none() {
        return None;
    }
    Some((
        twin?,
        Staging {
            buffer: buffer?,
            depth: depth_print,
            twin: twin_print,
            unorm24,
            words: (size / 4) as u32,
        },
    ))
}

/// The in-place conversion of 24-bit unorm depth (low bits of each word)
/// to and from 32-bit floats.
const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=2, b0), UAV(u0)"
cbuffer C : register(b0) { uint words; uint to_float; };
RWByteAddressBuffer B : register(u0);
[RootSignature(RS)]
[numthreads(256, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.y * 65535u * 256u + id.x;
    if (i >= words) return;
    uint w = B.Load(i * 4);
    uint o;
    if (to_float != 0) {
        o = asuint(float(w & 0xFFFFFFu) / 16777215.0);
    } else {
        o = uint(saturate(asfloat(w)) * 16777215.0 + 0.5);
    }
    B.Store(i * 4, o);
}
"#;

struct Converter {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Converter {}
// SAFETY: as above.
unsafe impl Sync for Converter {}

fn converter() -> Option<&'static Converter> {
    static MADE: std::sync::OnceLock<Option<Converter>> = std::sync::OnceLock::new();
    MADE.get_or_init(|| {
        let device = &host()?.device;
        let code = crate::indirect::dxc_compile_as(SOURCE, windows::core::w!("cs_6_0"))
            .inspect_err(|e| tracing::warn!(error = %e, "no depth converter: planar twins off"))
            .ok()?;
        // SAFETY: the blob's own bytes; the root signature is inside it.
        unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &code).ok()?;
            let pso = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                })
                .ok()?;
            Some(Converter { root, pso })
        }
    })
    .as_ref()
}

fn location(
    resource: &ID3D12Resource,
    footprint: Option<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(resource) },
        Type: if footprint.is_some() {
            D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT
        } else {
            D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX
        },
        Anonymous: match footprint {
            Some(f) => D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: f,
            },
            None => D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        },
    }
}

/// Records, in `list`, the copy of the depth plane of `depth` into `twin`
/// (`to_twin`) or of `twin` into the depth plane. The source must be in
/// the copy-source state and the destination in copy-dest. True if it
/// replaced the list's compute root signature and pipeline (D24S8): the
/// caller binds its own again.
pub(crate) fn copy(
    list: &HostList,
    depth: &ID3D12Resource,
    twin: &ID3D12Resource,
    s: &Staging,
    to_twin: bool,
) -> bool {
    let l = &list.list;
    let b = &s.buffer;
    let (src, dst, src_print, dst_print) = if to_twin {
        (depth, twin, s.depth, s.twin)
    } else {
        (twin, depth, s.twin, s.depth)
    };
    let converter = s.unorm24.then(converter).flatten();
    // SAFETY: an open list; live resources in the states named.
    unsafe {
        l.ResourceBarrier(&[transition(
            b,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )]);
        l.CopyTextureRegion(&location(b, Some(src_print)), 0, 0, 0, &location(src, None), None);
        let mut now = D3D12_RESOURCE_STATE_COPY_DEST;
        if let Some(c) = converter {
            l.ResourceBarrier(&[transition(b, now, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            now = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
            l.SetComputeRootSignature(&c.root);
            l.SetPipelineState(&c.pso);
            let constants = [s.words, u32::from(to_twin)];
            l.SetComputeRoot32BitConstants(0, 2, constants.as_ptr().cast(), 0);
            l.SetComputeRootUnorderedAccessView(1, b.GetGPUVirtualAddress());
            let groups = s.words.div_ceil(256);
            l.Dispatch(groups.min(65535), groups.div_ceil(65535), 1);
            l.ResourceBarrier(&[crate::indirect::uav_barrier()]);
        }
        l.ResourceBarrier(&[transition(b, now, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        l.CopyTextureRegion(&location(dst, None), 0, 0, 0, &location(b, Some(dst_print)), None);
        l.ResourceBarrier(&[transition(
            b,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_COMMON,
        )]);
    }
    list.keep(b);
    list.keep(depth);
    list.keep(twin);
    converter.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A depth target of `format` (`width` by 4), cleared to `value`.
    fn depth_target(format: DXGI_FORMAT, width: u32) -> Option<ID3D12Resource> {
        let host = host()?;
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(width),
            Height: 4,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let mut r: Option<ID3D12Resource> = None;
        // SAFETY: a legal description; the out pointer is ours.
        unsafe {
            host.device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_DEPTH_WRITE,
                    None,
                    &mut r,
                )
                .ok()?;
        }
        r
    }

    /// Depth `cleared` copied into the twin reads as `cleared`; twin values
    /// copied back into the depth plane read back from it (as the copy
    /// layout's words) as `back` gives them.
    fn round_trip(format: DXGI_FORMAT, cleared: f32, written: f32, back: impl Fn(u32) -> f32) {
        let Some(host) = host() else { return };
        let width = 64;
        let Some(depth) = depth_target(format, width) else {
            eprintln!("no depth target of {format:?}; skipped");
            return;
        };
        let (twin, staging) = make(&depth).expect("a planar twin");
        let (shared, data) = host.shared_buffer(staging.words as u64 * 4).expect("a buffer");
        let words = staging.words as usize;
        let read = || -> Vec<u32> {
            // SAFETY: the buffer's own mapped words; the list ran.
            unsafe { std::slice::from_raw_parts(data.cast::<u32>(), words) }.to_vec()
        };
        // Clear, depth to twin, twin to the shared buffer.
        let list = host.new_list().unwrap();
        let l = &list.list;
        let dsv = host.dsv(&depth, None);
        // SAFETY: an open list and live resources in the states named.
        unsafe {
            l.ClearDepthStencilView(dsv, D3D12_CLEAR_FLAG_DEPTH, cleared, 0, None);
            l.ResourceBarrier(&[
                transition(&depth, D3D12_RESOURCE_STATE_DEPTH_WRITE, D3D12_RESOURCE_STATE_COPY_SOURCE),
                transition(&twin, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST),
            ]);
        }
        copy(&list, &depth, &twin, &staging, true);
        // SAFETY: as above.
        unsafe {
            l.ResourceBarrier(&[transition(
                &twin,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            l.CopyTextureRegion(
                &location(&shared, Some(staging.twin)),
                0,
                0,
                0,
                &location(&twin, None),
                None,
            );
        }
        list.close();
        host.execute(&[&list]);
        let words_back = read();
        let row = staging.twin.Footprint.RowPitch as usize / 4;
        for y in 0..4 {
            for x in 0..width as usize {
                let v = f32::from_bits(words_back[y * row + x]);
                assert!((v - cleared).abs() < 1e-6, "twin ({x}, {y}) = {v}, depth was {cleared}");
            }
        }
        // Twin written with `written`, twin to depth, depth to the buffer.
        // SAFETY: the buffer's own mapped words; no list is using it.
        unsafe {
            std::slice::from_raw_parts_mut(data.cast::<u32>(), words).fill(written.to_bits());
        }
        let list = host.new_list().unwrap();
        let l = &list.list;
        // SAFETY: as above; the states are where the first list left them.
        unsafe {
            l.ResourceBarrier(&[transition(
                &twin,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
            l.CopyTextureRegion(
                &location(&twin, None),
                0,
                0,
                0,
                &location(&shared, Some(staging.twin)),
                None,
            );
            l.ResourceBarrier(&[
                transition(&twin, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE),
                transition(&depth, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST),
            ]);
        }
        copy(&list, &depth, &twin, &staging, false);
        // SAFETY: as above.
        unsafe {
            l.ResourceBarrier(&[transition(
                &depth,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            l.CopyTextureRegion(
                &location(&shared, Some(staging.depth)),
                0,
                0,
                0,
                &location(&depth, None),
                None,
            );
        }
        list.close();
        host.execute(&[&list]);
        let words_back = read();
        let row = staging.depth.Footprint.RowPitch as usize / 4;
        for y in 0..4 {
            for x in 0..width as usize {
                let v = back(words_back[y * row + x]);
                assert!((v - written).abs() < 1e-6, "depth ({x}, {y}) = {v}, twin was {written}");
            }
        }
    }

    #[test]
    fn d24s8_depth_goes_to_its_twin_and_back() {
        round_trip(DXGI_FORMAT_D24_UNORM_S8_UINT, 0.25, 0.625, |w| {
            (w & 0xFF_FFFF) as f32 / 16_777_215.0
        });
    }

    #[test]
    fn d32s8_depth_goes_to_its_twin_and_back() {
        round_trip(DXGI_FORMAT_D32_FLOAT_S8X24_UINT, 0.375, 0.8125, f32::from_bits);
    }
}
