//! What the host GPU writes into a linear texture goes back to title memory
//! after the list that writes it has run, as what shaders write into title
//! buffers does (`VICTORY_TEXTURE_BACK=0` goes back to leaving it on the
//! host).
//!
//! On the console the CPU and the GPU share memory: a texture a shader
//! writes holds the result where the title's CPU can read it. Here a texture
//! the host GPU renders or writes has its contents in a host texture only;
//! title memory keeps what it held (`crate::texture::host_written`). The
//! title reads some such textures with its CPU every frame: the water's
//! height maps (256x256 R32_FLOAT, 64x64 R32G32_FLOAT, 128x128 R16G16) that
//! its buoyancy and swimming sample. Run `water-peek-2`
//! (`VICTORY_READ_TRAP=1`) found 38 textures written by unordered access and
//! read by the title's code and its `memcpy` from the first world frame on;
//! with them reading old bytes the character walked on the sea bed and a
//! boat sank.
//!
//! Which textures: those in the console's linear layout (`layout` 0x100,
//! swizzle mode 0), as every one of the 38 was: a title lays out a texture
//! linearly when its CPU is to read it, and tiled ones it reads with the
//! GPU. Their rows are plain rows at the layout's pitch, so the way back is
//! a copy into a read-back buffer at the end of the list and, once the list
//! has run, its rows into title memory at the console's pitch: the reverse
//! of the upload (`HostList::defer_read_back`, which the relay does when it
//! lands the list's flight, before the fence signals and bottom-of-pipe
//! writes behind it, so a title that waits for its fence reads them).
//!
//! Refused, each with its reason said once: tiled layouts, depth and
//! stencil, multisampled and 3D textures, textures over
//! `VICTORY_TEXTURE_BACK_MB` (8) of title memory, and a host format whose
//! rows are not the console's bytes.
//!
//! shortcut: a read-back buffer per subresource and list (as texture to
//! buffer copies have); pool them if the count grows. A texture the title
//! releases while a list that writes it is in the air would have its old
//! memory written (the title waits for its work before releasing, as far
//! as is known).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::object::This;

/// Whether the switch is on (on unless `VICTORY_TEXTURE_BACK=0`).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_BACK").is_none_or(|v| v != "0"))
}

/// The most bytes of title memory a texture brought back may take.
fn most() -> u64 {
    static MOST: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        std::env::var("VICTORY_TEXTURE_BACK_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(8) << 20
    })
}

/// Since the last frame line: subresources brought back, and their bytes.
pub(crate) static BROUGHT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// One subresource's way back: its index on the host, where its rows go
/// in title memory, the bytes of a row, the rows, the console's row pitch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sub {
    pub(crate) index: u32,
    pub(crate) offset: u64,
    pub(crate) row: usize,
    pub(crate) rows: usize,
    pub(crate) pitch: usize,
}

/// A texture's way back, or why it has none (said once per reason).
type Plan = Result<Arc<(usize, Vec<Sub>)>, &'static str>;

static PLANS: Mutex<Option<HashMap<usize, Plan>>> = Mutex::new(None);

/// The host's copyable rows of each subresource: (bytes of a row, rows).
/// `None` when the host has no texture.
pub(crate) type HostRows = Vec<(usize, usize)>;

/// The way back for a texture of console description `layout` whose host
/// copy has `host` rows per subresource (mips of slice 0, then of slice 1,
/// ...): where each subresource's rows go, or why it cannot go back.
pub(crate) fn plan_for(layout: &victory_formats::texture::Texture, host: &HostRows, most: u64) -> Result<Vec<Sub>, &'static str> {
    use victory_formats::texture::{Dimension, Swizzle};
    let [plane] = &layout.planes[..] else {
        return Err("a texture of several planes (depth and stencil)");
    };
    let l = &plane.layout;
    if l.desc.swizzle != Swizzle::LINEAR {
        return Err("a tiled layout");
    }
    if l.desc.dimension == Dimension::Tex3d {
        return Err("a 3D texture");
    }
    if layout.size > most {
        return Err("larger than VICTORY_TEXTURE_BACK_MB");
    }
    let mips = l.mips.len();
    if mips == 0 || host.len() != mips * l.slices as usize {
        return Err("subresources other than the console's");
    }
    let bytes = l.desc.element_bytes as usize;
    let mut subs = Vec::with_capacity(host.len());
    for (i, &(row, rows)) in host.iter().enumerate() {
        let (mip, slice) = ((i % mips) as u32, (i / mips) as u32);
        let m = &l.mips[mip as usize];
        // Rows of elements (blocks, for block formats).
        let console_row = m.width as usize * bytes;
        if row != console_row || rows != m.height as usize {
            return Err("a host format whose rows are not the console's bytes");
        }
        let offset = l.offset(mip, 0, 0, slice).map_err(|_| "a subresource without an address")?;
        let pitch = m.pitch as usize * bytes;
        if offset + (pitch * (rows - 1) + row) as u64 > layout.size {
            return Err("rows past the texture's memory");
        }
        subs.push(Sub { index: i as u32, offset, row, rows, pitch });
    }
    Ok(subs)
}

/// The way back for `resource`, made once.
fn plan(resource: This) -> Option<Arc<(usize, Vec<Sub>)>> {
    let mut plans = PLANS.lock().unwrap_or_else(|e| e.into_inner());
    let plans = plans.get_or_insert_with(HashMap::new);
    if let Some(p) = plans.get(&(resource as usize)) {
        return p.as_ref().ok().cloned();
    }
    let made = make(resource);
    match &made {
        Ok(p) => tracing::debug!(resource = ?resource, subresources = p.1.len(), "a linear texture the host GPU writes goes back to title memory"),
        Err(why) => once_per(why),
    }
    let back = made.as_ref().ok().cloned();
    plans.insert(resource as usize, made);
    back
}

fn once_per(why: &'static str) {
    static SAID: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.contains(&why) && why != "a tiled layout" {
        said.push(why);
        tracing::info!("a texture the host GPU writes stays on the host: {why}");
    }
}

fn make(resource: This) -> Plan {
    use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    if crate::resource::depth_and_unordered(resource) {
        return Err("a depth texture");
    }
    let (memory, desc) = crate::resource::texture_memory(resource).ok_or("no title memory")?;
    let layout = crate::resource::texture_layout(&desc).ok_or("no console layout")?;
    if layout.planes.first().is_some_and(|p| p.layout.desc.swizzle != victory_formats::texture::Swizzle::LINEAR) {
        return Err("a tiled layout");
    }
    let texture = crate::resource::host_resource(resource).ok_or("no host texture")?;
    let host = crate::host::host().ok_or("no host")?;
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    if d.SampleDesc.Count > 1 {
        return Err("a multisampled texture");
    }
    if d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.DepthOrArraySize > 1 && d.Height > 1 {
        return Err("a 3D texture");
    }
    let count = u32::from(d.MipLevels) * u32::from(d.DepthOrArraySize);
    let mut rows = vec![0u32; count as usize];
    let mut sizes = vec![0u64; count as usize];
    // SAFETY: outputs for `count` subresources.
    unsafe {
        host.device.GetCopyableFootprints(&d, 0, count, 0, None, Some(rows.as_mut_ptr()), Some(sizes.as_mut_ptr()), None);
    }
    let host_rows: HostRows = sizes.iter().zip(&rows).map(|(&s, &r)| (s as usize, r as usize)).collect();
    let subs = plan_for(&layout, &host_rows, most())?;
    Ok(Arc::new((memory as usize, subs)))
}

/// The title released `resource`: its way back goes (another resource may
/// be made at the same address, with another description).
pub(crate) fn forget(resource: usize) {
    if let Some(plans) = PLANS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        plans.remove(&resource);
    }
}

/// A list's GPU work writes `resource` (a render target, unordered access):
/// if it goes back, the list copies it out when it is closed.
pub(crate) fn written(list: &crate::host::HostList, resource: This) {
    if on() && !resource.is_null() && plan(resource).is_some() {
        list.defer_texture_back(resource as usize);
    }
}

/// At the list's close: the textures it wrote that go back are copied into
/// read-back buffers, whose rows go to title memory once it has run.
pub(crate) fn record(list: &crate::host::HostList, resources: &[usize]) {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_TEXTURE_COPY_LOCATION, D3D12_TEXTURE_COPY_LOCATION_0,
        D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
    };
    const COPY_SOURCE: u32 = 0x800;
    let Some(host) = crate::host::host() else { return };
    for &r in resources {
        let resource = r as This;
        let Some(plan) = plan(resource) else { continue };
        let Some(texture) = crate::resource::host_resource(resource) else { continue };
        crate::list::ensure_state(list, resource, COPY_SOURCE);
        // SAFETY: a live resource.
        let d = unsafe { texture.GetDesc() };
        let (memory, subs) = &*plan;
        for s in subs {
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut total = 0u64;
            // SAFETY: outputs for one subresource.
            unsafe {
                host.device.GetCopyableFootprints(&d, s.index, 1, 0, Some(&mut footprint), None, None, Some(&mut total));
            }
            let Some(buffer) = host.read_back_buffer(total) else { return };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: a borrowed pointer the location never releases.
                pResource: unsafe { std::mem::transmute_copy(&buffer) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: as above.
                pResource: unsafe { std::mem::transmute_copy(texture) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: s.index },
            };
            // SAFETY: an open list; the texture in the copy-source state,
            // our buffer, which the list keeps until it is reset.
            unsafe { list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
            // The rows land `row` bytes each, 256-byte pitched, as
            // `read_backs` takes them.
            debug_assert_eq!(footprint.Footprint.RowPitch as usize, s.row.next_multiple_of(256));
            list.defer_read_back(buffer, (*memory + s.offset as usize) as *mut u8, [s.row, s.rows, s.pitch]);
            BROUGHT[0].fetch_add(1, Ordering::Relaxed);
            BROUGHT[1].fetch_add((s.row * s.rows) as u64, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_formats::texture::{Dimension, Swizzle, Texture, TextureDesc};

    fn texture(width: u32, height: u32, format: u32, swizzle: Swizzle, mips: u32) -> Texture {
        Texture::new(&TextureDesc {
            dimension: Dimension::Tex2d,
            width,
            height,
            depth_or_array: 1,
            mips,
            format,
            samples: 1,
            swizzle,
        })
        .unwrap()
    }

    /// The formats the title reads back: each row goes to the console's
    /// own address of that row's first element.
    #[test]
    fn linear_rows_go_to_the_consoles_addresses() {
        for (w, h, format, bytes) in [(256, 256, 41, 4), (64, 64, 16, 8), (128, 128, 36, 4), (64, 64, 50, 2)] {
            let t = texture(w, h, format, Swizzle::LINEAR, 1);
            let subs = plan_for(&t, &vec![(w as usize * bytes, h as usize)], 8 << 20).unwrap();
            assert_eq!(subs.len(), 1);
            let s = subs[0];
            assert_eq!((s.row, s.rows), (w as usize * bytes, h as usize));
            let l = &t.planes[0].layout;
            for y in [0, 1, h / 2, h - 1] {
                assert_eq!(s.offset + (y as usize * s.pitch) as u64, l.offset(0, 0, y, 0).unwrap(), "f{format} row {y}");
            }
            assert!(s.pitch >= s.row);
        }
    }

    /// Mips each get their own place, at the console's offsets.
    #[test]
    fn mips_go_to_their_own_offsets() {
        let t = texture(64, 64, 41, Swizzle::LINEAR, 3);
        let host = vec![(256, 64), (128, 32), (64, 16)];
        let subs = plan_for(&t, &host, 8 << 20).unwrap();
        let l = &t.planes[0].layout;
        for (mip, s) in subs.iter().enumerate() {
            assert_eq!(s.offset, l.offset(mip as u32, 0, 0, 0).unwrap());
            assert_eq!(s.offset + s.pitch as u64, l.offset(mip as u32, 0, 1, 0).unwrap());
        }
    }

    /// Tiled layouts, big textures and rows the host lays out otherwise are
    /// refused with their reasons.
    #[test]
    fn what_cannot_go_back_is_refused() {
        let tiled = texture(256, 256, 41, Swizzle::SW_64KB_S, 1);
        assert_eq!(plan_for(&tiled, &vec![(1024, 256)], 8 << 20), Err("a tiled layout"));
        let big = texture(2048, 2048, 41, Swizzle::LINEAR, 1);
        assert_eq!(plan_for(&big, &vec![(8192, 2048)], 8 << 20), Err("larger than VICTORY_TEXTURE_BACK_MB"));
        let t = texture(256, 256, 41, Swizzle::LINEAR, 1);
        assert_eq!(plan_for(&t, &vec![(512, 256)], 8 << 20), Err("a host format whose rows are not the console's bytes"));
        assert_eq!(plan_for(&t, &vec![(1024, 256), (512, 128)], 8 << 20), Err("subresources other than the console's"));
    }
}
