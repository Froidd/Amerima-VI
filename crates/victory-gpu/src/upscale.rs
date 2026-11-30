//! The title's upscaler through the FidelityFX API, served by us
//! (`VICTORY_FFX=1`; DLSS stage D1).
//!
//! On a Series S the title picks AMD's FSR 4 when the console reports it
//! (type 7 of its upscaler choice, which `victory_game`'s patches turn into
//! its own, type 6). It loads `amd_fidelityfx_loader_xbox.dll` and calls
//! the FidelityFX API (`ffxCreateContext`, `ffxConfigure`, `ffxQuery`,
//! `ffxDispatch`, `ffxDestroyContext`, AMD's `ffx_api.h` and
//! `ffx_upscale.h`, MIT). FSR 4's own shaders do not run under this
//! runtime; with `VICTORY_FFX=1` that DLL is ours (`victory_hle`'s `ffx`
//! module) and the patches are left out, so the title hands every frame's
//! colour, depth, motion vectors, jitter and sizes to [`dispatch`]: what
//! DLSS needs, as OptiScaler takes them on the PC.
//!
//! Stage D1 (this): the queries are answered as FSR answers them (quality
//! ratios, render sizes, the Halton jitter sequence), and a dispatch
//! records a bilinear scale of the colour into the output on the title's
//! list, so that the picture reaches the screen this way at all. The first
//! dispatches are logged whole (sizes, formats, states, jitter, motion
//! vector scale, flags, camera), which stage D2 (DLSS through NVIDIA's NGX)
//! is written against.
//!
//! Layouts are the PC headers' (x64, MSVC); the title's DLL is built from
//! the same API. Untested on the console's build until a run logs it.

// The API's structures are laid out whole; not every field is read.
#![allow(dead_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::host::{HostList, host};
use crate::object::This;

/// Whether the title's FidelityFX DLLs are ours (`VICTORY_FFX=1`).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FFX").is_some_and(|v| v == "1"))
}

/// The black-screen diagnostics of 2026-11-28 (`VICTORY_FFX_DEBUG=1`): who
/// reads the output, read backs of its centre texel. Off by default: the
/// read watch looks up the memory of every texture a shader reads.
pub(crate) fn debug() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on() && std::env::var_os("VICTORY_FFX_DEBUG").is_some_and(|v| v == "1"))
}

// ffx_api.h
const RETURN_OK: u32 = 0;
const RETURN_ERROR: u32 = 1;
const RETURN_UNKNOWN_DESCTYPE: u32 = 2;
const RETURN_ERROR_PARAMETER: u32 = 6;
const QUERY_GET_VERSIONS: u64 = 4;
const QUERY_GET_PROVIDER_VERSION: u64 = 6;
// ffx_upscale.h
const CREATE_UPSCALE: u64 = 0x1_0000;
const DISPATCH_UPSCALE: u64 = 0x1_0001;
const QUERY_RATIO: u64 = 0x1_0002;
const QUERY_RENDER_SIZE: u64 = 0x1_0003;
const QUERY_PHASE_COUNT: u64 = 0x1_0004;
const QUERY_JITTER: u64 = 0x1_0005;
const DISPATCH_REACTIVE_MASK: u64 = 0x1_0006;
const QUERY_MEMORY: u64 = 0x1_0008;
const QUERY_MEMORY_V2: u64 = 0x1_0009;

#[repr(C)]
#[derive(Clone, Copy)]
struct Header {
    kind: u64,
    next: *const Header,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Size {
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Float2 {
    x: f32,
    y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct ResourceDesc {
    kind: u32,
    format: u32,
    width: u32,
    height: u32,
    depth: u32,
    mips: u32,
    flags: u32,
    usage: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Resource {
    resource: This,
    desc: ResourceDesc,
    state: u32,
}

#[repr(C)]
struct CreateUpscale {
    header: Header,
    flags: u32,
    max_render: Size,
    max_upscale: Size,
    message: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DispatchUpscale {
    header: Header,
    list: This,
    color: Resource,
    depth: Resource,
    motion: Resource,
    exposure: Resource,
    reactive: Resource,
    transparency: Resource,
    output: Resource,
    jitter: Float2,
    motion_scale: Float2,
    render: Size,
    upscale: Size,
    sharpening: u8,
    sharpness: f32,
    frame_ms: f32,
    pre_exposure: f32,
    reset: u8,
    near: f32,
    far: f32,
    fov_y: f32,
    metres: f32,
    flags: u32,
}

const _: () = assert!(std::mem::size_of::<Resource>() == 48);
const _: () = assert!(std::mem::size_of::<DispatchUpscale>() == 432);

#[repr(C)]
struct QueryRatio {
    header: Header,
    quality: u32,
    ratio: *mut f32,
}

#[repr(C)]
struct QueryRenderSize {
    header: Header,
    display_width: u32,
    display_height: u32,
    quality: u32,
    width: *mut u32,
    height: *mut u32,
}

#[repr(C)]
struct QueryPhaseCount {
    header: Header,
    render_width: u32,
    display_width: u32,
    count: *mut i32,
}

#[repr(C)]
struct QueryJitter {
    header: Header,
    index: i32,
    phases: i32,
    x: *mut f32,
    y: *mut f32,
}

#[repr(C)]
struct QueryMemory {
    header: Header,
    usage: *mut [u64; 2],
}

#[repr(C)]
struct QueryMemoryV2 {
    header: Header,
    device: *const c_void,
    max_render: Size,
    max_upscale: Size,
    flags: u32,
    usage: *mut [u64; 2],
}

#[repr(C)]
struct QueryVersions {
    header: Header,
    create_kind: u64,
    device: *const c_void,
    count: *mut u64,
    ids: *mut u64,
    names: *mut *const u8,
}

#[repr(C)]
struct QueryProviderVersion {
    header: Header,
    id: u64,
    name: *const u8,
}

const VERSION_NAME: &[u8] = b"VIctory upscaler (D1 bilinear)\0";
const VERSION_ID: u64 = 0x5649_0001;

/// A context the title made.
struct Context {
    flags: u32,
    max_render: Size,
    max_upscale: Size,
    dispatches: AtomicU64,
}

/// Logs one line per kind of thing, the first few times.
fn once(what: &str, kind: u64) {
    static SAID: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.iter().any(|(w, k)| w == what && *k == kind) || said.len() > 64 {
        return;
    }
    said.push((what.to_owned(), kind));
    tracing::warn!(kind = format_args!("{kind:#x}"), "FidelityFX {what}");
}

/// The chain behind `first`, for the log.
fn chain(first: *const Header) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = first;
    while !at.is_null() && out.len() < 8 {
        // SAFETY: the title's chain of headers.
        let h = unsafe { &*at };
        out.push(format!("{:#x}", h.kind));
        at = h.next;
    }
    out
}

/// FSR's per-dimension ratio for a quality mode.
fn ratio(quality: u32) -> Option<f32> {
    Some(match quality {
        0 => 1.0,
        1 => 1.5,
        2 => 1.7,
        3 => 2.0,
        4 => 3.0,
        _ => return None,
    })
}

/// FSR's jitter phase count: 8 times the square of the scale.
fn phase_count(render_width: u32, display_width: u32) -> i32 {
    if render_width == 0 {
        return 8;
    }
    let scale = display_width as f32 / render_width as f32;
    (8.0 * scale * scale) as i32
}

fn halton(mut index: i32, base: i32) -> f32 {
    let (mut f, mut result) = (1.0f32, 0.0f32);
    while index > 0 {
        f /= base as f32;
        result += f * (index % base) as f32;
        index /= base;
    }
    result
}

/// FSR's jitter offset at `index` of `phases`, in render pixels.
fn jitter(index: i32, phases: i32) -> (f32, f32) {
    let phases = phases.max(1);
    let i = index.rem_euclid(phases) + 1;
    (halton(i, 2) - 0.5, halton(i, 3) - 0.5)
}

/// `ffxCreateContext`.
pub extern "system" fn create_context(context: *mut *mut c_void, desc: *const c_void, _alloc: *const c_void) -> u32 {
    let desc = desc.cast::<Header>();
    if context.is_null() || desc.is_null() {
        return RETURN_ERROR_PARAMETER;
    }
    // SAFETY: the title's descriptor.
    let kind = unsafe { (*desc).kind };
    let links = chain(desc);
    if kind != CREATE_UPSCALE {
        tracing::warn!(?links, "FidelityFX: a context of an effect other than the upscaler, refused");
        return RETURN_UNKNOWN_DESCTYPE;
    }
    // SAFETY: the type says what it is.
    let d = unsafe { &*desc.cast::<CreateUpscale>() };
    tracing::warn!(
        flags = format_args!("{:#x}", d.flags),
        max_render = ?d.max_render,
        max_upscale = ?d.max_upscale,
        ?links,
        "FidelityFX: the title makes an upscaler context (ours)"
    );
    let made = Box::new(Context {
        flags: d.flags,
        max_render: d.max_render,
        max_upscale: d.max_upscale,
        dispatches: AtomicU64::new(0),
    });
    // SAFETY: the title's out pointer.
    unsafe { *context = Box::into_raw(made).cast() };
    RETURN_OK
}

/// `ffxDestroyContext`.
pub extern "system" fn destroy_context(context: *mut *mut c_void, _alloc: *const c_void) -> u32 {
    if context.is_null() {
        return RETURN_ERROR_PARAMETER;
    }
    // SAFETY: the title's context, made by `create_context`.
    unsafe {
        let made = *context;
        if !made.is_null() {
            let made = Box::from_raw(made.cast::<Context>());
            tracing::warn!(dispatches = made.dispatches.load(Ordering::Relaxed), "FidelityFX: upscaler context destroyed");
            *context = std::ptr::null_mut();
        }
    }
    RETURN_OK
}

/// `ffxConfigure`: taken and logged; nothing of it changes the scale.
pub extern "system" fn configure(_context: *mut *mut c_void, desc: *const c_void) -> u32 {
    let desc = desc.cast::<Header>();
    if !desc.is_null() {
        // SAFETY: the title's descriptor.
        once("configure", unsafe { (*desc).kind });
    }
    RETURN_OK
}

/// `ffxQuery`, as FSR answers.
pub extern "system" fn query(_context: *mut *mut c_void, desc: *mut c_void) -> u32 {
    let desc = desc.cast::<Header>();
    if desc.is_null() {
        return RETURN_ERROR_PARAMETER;
    }
    // SAFETY: the title's descriptor; each type says its layout, and the
    // out pointers are the title's.
    unsafe {
        let kind = (*desc).kind;
        once("query", kind);
        match kind {
            QUERY_RATIO => {
                let q = &*desc.cast::<QueryRatio>();
                let Some(r) = ratio(q.quality) else { return RETURN_ERROR_PARAMETER };
                if !q.ratio.is_null() {
                    *q.ratio = r;
                }
            }
            QUERY_RENDER_SIZE => {
                let q = &*desc.cast::<QueryRenderSize>();
                let Some(r) = ratio(q.quality) else { return RETURN_ERROR_PARAMETER };
                let (w, h) = ((q.display_width as f32 / r) as u32, (q.display_height as f32 / r) as u32);
                if !q.width.is_null() {
                    *q.width = w;
                }
                if !q.height.is_null() {
                    *q.height = h;
                }
                static SAID: AtomicU64 = AtomicU64::new(0);
                if SAID.fetch_add(1, Ordering::Relaxed) < 4 {
                    tracing::warn!(
                        quality = q.quality,
                        display = format_args!("{}x{}", q.display_width, q.display_height),
                        render = format_args!("{w}x{h}"),
                        "FidelityFX: render size asked"
                    );
                }
            }
            QUERY_PHASE_COUNT => {
                let q = &*desc.cast::<QueryPhaseCount>();
                if !q.count.is_null() {
                    *q.count = phase_count(q.render_width, q.display_width);
                }
            }
            QUERY_JITTER => {
                let q = &*desc.cast::<QueryJitter>();
                let (x, y) = jitter(q.index, q.phases);
                if !q.x.is_null() {
                    *q.x = x;
                }
                if !q.y.is_null() {
                    *q.y = y;
                }
            }
            QUERY_MEMORY => {
                let q = &*desc.cast::<QueryMemory>();
                if !q.usage.is_null() {
                    *q.usage = [0; 2];
                }
            }
            QUERY_MEMORY_V2 => {
                let q = &*desc.cast::<QueryMemoryV2>();
                if !q.usage.is_null() {
                    *q.usage = [0; 2];
                }
            }
            QUERY_GET_VERSIONS => {
                let q = &*desc.cast::<QueryVersions>();
                if q.count.is_null() {
                    return RETURN_ERROR_PARAMETER;
                }
                let room = *q.count;
                *q.count = 1;
                if room >= 1 {
                    if !q.ids.is_null() {
                        *q.ids = VERSION_ID;
                    }
                    if !q.names.is_null() {
                        *q.names = VERSION_NAME.as_ptr();
                    }
                }
            }
            QUERY_GET_PROVIDER_VERSION => {
                let q = &mut *desc.cast::<QueryProviderVersion>();
                q.id = VERSION_ID;
                q.name = VERSION_NAME.as_ptr();
            }
            _ => {
                tracing::warn!(kind = format_args!("{kind:#x}"), "FidelityFX: a query this layer does not know");
                return RETURN_UNKNOWN_DESCTYPE;
            }
        }
    }
    RETURN_OK
}

/// `ffxDispatch`: the upscale, recorded on the title's list.
pub extern "system" fn dispatch(context: *mut *mut c_void, desc: *const c_void) -> u32 {
    let desc = desc.cast::<Header>();
    if desc.is_null() {
        return RETURN_ERROR_PARAMETER;
    }
    // SAFETY: the title's descriptor.
    let kind = unsafe { (*desc).kind };
    once("dispatch", kind);
    match kind {
        DISPATCH_UPSCALE => {}
        // The reactive mask only feeds FSR's own passes.
        DISPATCH_REACTIVE_MASK => return RETURN_OK,
        _ => return RETURN_UNKNOWN_DESCTYPE,
    }
    // SAFETY: the type says what it is.
    let d = unsafe { &*desc.cast::<DispatchUpscale>() };
    // SAFETY: the context `create_context` made, if the title passes one.
    let made = unsafe { context.as_ref().and_then(|c| c.cast::<Context>().as_ref()) };
    let n = made.map_or(0, |m| m.dispatches.fetch_add(1, Ordering::Relaxed));
    if n < 6 {
        log_dispatch(d, made);
    }
    if debug() {
        watch_output(d.output.resource, n);
    }
    probe_read(n);
    if record(d, made.map_or(0, |m| m.flags), n) { RETURN_OK } else { RETURN_ERROR }
}

fn describe(r: &Resource) -> String {
    let host = crate::resource::host_resource(r.resource).map(|t| {
        // SAFETY: a live texture.
        let h = unsafe { t.GetDesc() };
        format!(" host {}x{} format {} flags {:#x}", h.Width, h.Height, h.Format.0, h.Flags.0)
    });
    format!(
        "{:?} {}x{} ffx format {} state {:#x}{}",
        r.resource,
        r.desc.width,
        r.desc.height,
        r.desc.format,
        r.state,
        host.unwrap_or_else(|| " (no host texture)".into())
    )
}

fn log_dispatch(d: &DispatchUpscale, made: Option<&Context>) {
    tracing::warn!(
        context = ?made.map(|m| (format!("{:#x}", m.flags), m.max_render, m.max_upscale)),
        render = ?d.render,
        upscale = ?d.upscale,
        jitter = ?d.jitter,
        motion_scale = ?d.motion_scale,
        flags = format_args!("{:#x}", d.flags),
        reset = d.reset,
        pre_exposure = d.pre_exposure,
        frame_ms = d.frame_ms,
        camera = format_args!("near {} far {} fov {} metres {}", d.near, d.far, d.fov_y, d.metres),
        sharpening = format_args!("{} {}", d.sharpening, d.sharpness),
        links = ?chain(&d.header),
        "FidelityFX dispatch"
    );
    for (name, r) in [
        ("color", &d.color),
        ("depth", &d.depth),
        ("motion", &d.motion),
        ("exposure", &d.exposure),
        ("reactive", &d.reactive),
        ("transparency", &d.transparency),
        ("output", &d.output),
    ] {
        if !r.resource.is_null() {
            tracing::warn!("FidelityFX dispatch {name}: {}", describe(r));
        }
    }
}

/// The output of the last dispatch: the title's resource and its title
/// memory (address, bytes), for [`note_read`].
static OUTPUT: AtomicU64 = AtomicU64::new(0);
static OUTPUT_AT: AtomicU64 = AtomicU64::new(0);
static OUTPUT_BYTES: AtomicU64 = AtomicU64::new(0);
/// Reads of the output since the last report: through the same resource,
/// through another texture in its memory.
static READS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The title memory of a texture: address and bytes, if it is placed.
fn memory_of(resource: This) -> Option<(u64, u64)> {
    let (at, desc) = crate::resource::texture_memory(resource)?;
    // SAFETY: 56 bytes in the description's layout, as `crate::texture::host_written` reads them.
    let words = unsafe { std::ptr::from_ref(&desc).cast::<[u32; 14]>().read_unaligned() };
    let bytes = crate::resource::placed_bytes(&words).unwrap_or(0);
    (!at.is_null() && bytes > 0).then_some((at as u64, bytes))
}

/// A shader view reads `resource` (`crate::draw`'s `readable`, with
/// `VICTORY_FFX=1`): counted if it is the output of the last upscale, or
/// another texture in the output's memory (said once each, with its kind).
pub(crate) fn note_read(resource: This) {
    let output = OUTPUT.load(Ordering::Relaxed);
    if output == 0 || resource.is_null() {
        return;
    }
    if resource as u64 == output {
        READS[0].fetch_add(1, Ordering::Relaxed);
        return;
    }
    let (at, bytes) = (OUTPUT_AT.load(Ordering::Relaxed), OUTPUT_BYTES.load(Ordering::Relaxed));
    if at == 0 {
        return;
    }
    let Some((there, len)) = memory_of(resource) else { return };
    if there + len <= at || there >= at + bytes {
        return;
    }
    READS[1].fetch_add(1, Ordering::Relaxed);
    static SAID: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.len() < 16 && !said.contains(&(resource as usize)) {
        said.push(resource as usize);
        let host = crate::resource::host_resource(resource).map(|t| {
            // SAFETY: a live texture.
            let h = unsafe { t.GetDesc() };
            format!("{}x{} format {} flags {:#x}", h.Width, h.Height, h.Format.0, h.Flags.0)
        });
        tracing::warn!(
            ?resource,
            offset = there as i64 - at as i64,
            bytes = len,
            ?host,
            alias_of_output = crate::resource::alias_of(resource).is_some_and(|o| o as u64 == output),
            "FidelityFX: another texture in the output's memory is read (its host copy is not the output's)"
        );
    }
}

/// Notes the output of a dispatch and says what read the last one.
fn watch_output(output: This, n: u64) {
    if OUTPUT.swap(output as u64, Ordering::Relaxed) != output as u64 {
        let (at, bytes) = memory_of(output).unwrap_or((0, 0));
        OUTPUT_AT.store(at, Ordering::Relaxed);
        OUTPUT_BYTES.store(bytes, Ordering::Relaxed);
        tracing::warn!(?output, address = format_args!("{at:#x}"), bytes, "FidelityFX: the output's title memory");
    }
    if n < 8 || n % 120 == 0 {
        let direct = READS[0].swap(0, Ordering::Relaxed);
        let other = READS[1].swap(0, Ordering::Relaxed);
        tracing::warn!(dispatch = n, direct, other, "FidelityFX: reads of the output since the last report (same resource, another texture in its memory)");
    }
}

/// Read backs of one texel at the centre of the output and of the colour,
/// for the first [`PROBES`] dispatches: whether what is written lands (the
/// picture stayed black with magenta written, runs fill/copy/watch of
/// 2026-11-28, while the title reads the output five times a frame).
const PROBES: u64 = 60;
/// Slots in the read-back ring, each 1024 bytes (output at 0, colour at
/// 512: placed footprints are 512-byte aligned).
const PROBE_SLOTS: u64 = 32;
/// How many dispatches later a slot is read (the frames in flight).
const PROBE_LAG: u64 = 16;

fn probe_buffer() -> Option<&'static ID3D12Resource> {
    static BUFFER: OnceLock<Option<ID3D12Resource>> = OnceLock::new();
    BUFFER.get_or_init(|| host()?.read_back_buffer(PROBE_SLOTS * 1024)).as_ref()
}

/// Copies the centre texel of the output and of the colour into slot `n`.
fn probe_record(list: &HostList, d: &DispatchUpscale, color: &ID3D12Resource, output: &ID3D12Resource, n: u64) {
    const COPY_SOURCE: u32 = 0x800;
    if n >= PROBES || !debug() {
        return;
    }
    let Some(buffer) = probe_buffer() else { return };
    list.keep(buffer);
    let slot = (n % PROBE_SLOTS) * 1024;
    // A sentinel (half-float NaN 0x7e00 in every word) the copies overwrite:
    // read back unchanged, the list had not run yet.
    // SAFETY: a read-back buffer of ours, written by the CPU in this slot
    // only, before the list that copies into it is submitted.
    unsafe {
        let mut data = std::ptr::null_mut();
        if buffer.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }), Some(&mut data)).is_ok() {
            let words = data.cast::<u8>().add(slot as usize).cast::<u16>();
            for k in 0..512 {
                words.add(k).write_unaligned(0x7e00);
            }
            buffer.Unmap(0, Some(&D3D12_RANGE { Begin: slot as usize, End: slot as usize + 1024 }));
        }
    }
    let l = &list.list;
    // SAFETY: an open list; the barrier names no resource.
    unsafe {
        l.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
    }
    for (offset, resource, texture) in [(0u64, d.output.resource, output), (512, d.color.resource, color)] {
        crate::list::ensure_state(list, resource, COPY_SOURCE);
        // SAFETY: a live texture.
        let desc = unsafe { texture.GetDesc() };
        let (x, y) = ((desc.Width / 2) as u32, desc.Height / 2);
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: slot + offset,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: view_format(desc.Format), Width: 1, Height: 1, Depth: 1, RowPitch: 256 },
        };
        // SAFETY: borrowed pointers the locations never release; an open
        // list, the texture in the copy source state, our buffer in copy
        // destination.
        unsafe {
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
            };
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let area = D3D12_BOX { left: x, top: y, front: 0, right: x + 1, bottom: y + 1, back: 1 };
            l.CopyTextureRegion(&dst, 0, 0, 0, &src, Some(&raw const area));
        }
    }
}

fn half(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((h >> 10) & 0x1f);
    let frac = f32::from(h & 0x3ff);
    sign * match exp {
        0 => frac * 2f32.powi(-24),
        31 => if frac == 0.0 { f32::INFINITY } else { f32::NAN },
        e => (1.0 + frac / 1024.0) * 2f32.powi(e - 15),
    }
}

/// Logs the slot written [`PROBE_LAG`] dispatches before `n`.
fn probe_read(n: u64) {
    if n < PROBE_LAG || n >= PROBES + PROBE_LAG || !debug() {
        return;
    }
    let Some(buffer) = probe_buffer() else { return };
    let at = ((n - PROBE_LAG) % PROBE_SLOTS) * 1024;
    let mut texels = [[0u16; 4]; 2];
    // SAFETY: a read-back buffer of ours; the range read lies inside it;
    // what the card wrote there a few frames ago (a slot still being
    // written shows the frame before).
    unsafe {
        let mut data = std::ptr::null_mut();
        let range = D3D12_RANGE { Begin: at as usize, End: at as usize + 1024 };
        if buffer.Map(0, Some(&range), Some(&mut data)).is_err() {
            return;
        }
        let base = data.cast::<u8>().add(at as usize);
        texels[0] = base.cast::<[u16; 4]>().read_unaligned();
        texels[1] = base.add(512).cast::<[u16; 4]>().read_unaligned();
        buffer.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
    }
    let show = |t: [u16; 4]| if t == [0x7e00; 4] { "not run yet (sentinel)".to_owned() } else { format!("{:?}", t.map(half)) };
    tracing::warn!(
        dispatch = n - PROBE_LAG,
        output = %show(texels[0]),
        colour = %show(texels[1]),
        "FidelityFX probe: the centre texel of the output and of the colour after the upscale (as R16G16B16A16_FLOAT)"
    );
}

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=9, b0), DescriptorTable(SRV(t0), UAV(u0)), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_LINEAR, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, addressW=TEXTURE_ADDRESS_CLAMP)"
cbuffer Set : register(b0) {
    uint2 render; uint2 out_size; float2 texels; float2 jitter; uint mode;
};
Texture2D<float4> color : register(t0);
RWTexture2D<float4> output : register(u0);
SamplerState linear_clamp : register(s0);

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void scale(uint3 at : SV_DispatchThreadID) {
    if (any(at.xy >= out_size)) return;
    // The output texel's centre in render pixels, then in the colour
    // texture's coordinates (the render size may be a part of it).
    float2 p = (float2(at.xy) + 0.5) * float2(render) / float2(out_size);
    float2 uv = min(p, float2(render) - 0.5) / texels;
    float4 c = color.SampleLevel(linear_clamp, uv, 0);
    // `VICTORY_FFX_SCALE=fill`: magenta, to see whether the output is what
    // reaches the screen; `=bright`: the colour times 16, to see a dark input.
    if (mode == 1) c = float4(1, 0, 1, 1);
    if (mode == 2) c = float4(c.rgb * 16.0, 1);
    output[at.xy] = c;
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    step: u64,
    next: AtomicU64,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

/// Pairs of views in the ring (one pair a dispatch; frames in flight are
/// far fewer).
const RING: u32 = 256;

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let device = &host()?.device;
        let made = (|| -> windows::core::Result<Pass> {
            let code = crate::host::compile(SOURCE, s!("scale"), s!("cs_5_1"))?;
            // SAFETY: the root signature is inside the shader; plain creations.
            unsafe {
                let root: ID3D12RootSignature = device.CreateRootSignature(0, &code)?;
                let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                };
                let pipeline = device.CreateComputePipelineState(&desc)?;
                let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 2 * RING,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })?;
                let step = u64::from(device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV));
                Ok(Pass { root, pipeline, views, step, next: AtomicU64::new(0) })
            }
        })();
        made.inspect_err(|e| tracing::warn!(error = %e, "FidelityFX: no scale pass")).ok()
    })
    .as_ref()
}

/// A format a view can take of a texture of `format`: typeless and depth
/// formats as the float or unorm they hold; sRGB as unorm (for a UAV).
fn view_format(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format {
        DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R32G32B32A32_TYPELESS => DXGI_FORMAT_R32G32B32A32_FLOAT,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_TYPELESS | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_R16G16_TYPELESS => DXGI_FORMAT_R16G16_FLOAT,
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_D32_FLOAT => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        other => other,
    }
}

/// Whether a view of `format` would be refused: typeless formats this pass
/// does not know a typed one for.
fn typeless(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_UNKNOWN
            | DXGI_FORMAT_R32G32B32_TYPELESS
            | DXGI_FORMAT_R16G16B16A16_TYPELESS
            | DXGI_FORMAT_R32G32_TYPELESS
            | DXGI_FORMAT_R10G10B10A2_TYPELESS
            | DXGI_FORMAT_R8G8B8A8_TYPELESS
            | DXGI_FORMAT_R16G16_TYPELESS
            | DXGI_FORMAT_R32_TYPELESS
            | DXGI_FORMAT_R8G8_TYPELESS
            | DXGI_FORMAT_R16_TYPELESS
            | DXGI_FORMAT_R8_TYPELESS
            | DXGI_FORMAT_B8G8R8A8_TYPELESS
    )
}

const NON_PIXEL_SHADER_RESOURCE: u32 = 0x40;
const UNORDERED_ACCESS: u32 = 0x8;

/// The title's texture brought up to date on `list` and moved to `state`.
fn ready(list: &HostList, resource: This, state: u32, write: bool) -> Option<&'static ID3D12Resource> {
    let texture = crate::resource::host_resource(resource)?;
    if !write && crate::texture::title_written(texture) {
        crate::texture::upload(list, resource, texture);
    }
    // As a title dispatch's views: a written texture is noted for its copy
    // back (`crate::texback`) and, if a depth texture, its colour twin is
    // what is written.
    if write {
        list.texture_written(resource);
    }
    list.twin_use(resource, write, write);
    if write {
        crate::texture::card_writes(list, resource, texture, None);
        crate::texture::host_written(resource);
    }
    crate::list::ensure_state(list, resource, state);
    // SAFETY: as `crate::resource::host_resource`: the title holds it, and
    // the list's states from here on.
    Some(unsafe { &*std::ptr::from_ref(texture) })
}

/// The D1 scale: colour into output, bilinear.
/// The upscaling, put in the title's list as host work
/// (`crate::list::external`): with `VICTORY_THIN=1` run where the list is
/// translated, on the list that is submitted.
fn record(d: &DispatchUpscale, flags: u32, n: u64) -> bool {
    struct Job(DispatchUpscale, u32, u64);
    // SAFETY: pointers to title objects that live until the list has run.
    unsafe impl Send for Job {}
    let job = Job(*d, flags, n);
    crate::list::external(
        d.list,
        Box::new(move |target| {
            let job = job;
            record_on(&job.0, job.1, job.2, target);
        }),
    );
    true
}

/// [`record`] on the host list behind `title_list`.
fn record_on(d: &DispatchUpscale, flags: u32, n: u64, title_list: This) -> bool {
    if n < 3 {
        tracing::warn!(
            dispatch = n,
            thin = crate::list::thin::on(),
            on_the_title_list = title_list == d.list,
            "FidelityFX: the upscaling is recorded (on the list that is submitted when thin recording is on)"
        );
    }
    let Some(pass) = pass() else { return false };
    // `VICTORY_FFX_SCALE=0`: nothing recorded (the title's FidelityFX path
    // alone, to tell its faults from ours).
    // `fill` and `bright`: test pictures (see the shader).
    static SCALE: OnceLock<Option<u32>> = OnceLock::new();
    let Some(mode) = *SCALE.get_or_init(|| match std::env::var("VICTORY_FFX_SCALE").as_deref() {
        Ok("0") => None,
        Ok("fill") => Some(1),
        Ok("bright") => Some(2),
        Ok("copy") => Some(3),
        _ => Some(0),
    }) else {
        return true;
    };
    // `copy`: the title's own copy method, the colour into the output's
    // top-left corner, unscaled: whether the output reaches the screen when
    // the emulator's own bookkeeping writes it.
    if mode == 3 {
        crate::list::copy_corner(title_list, d.output.resource, d.color.resource);
        return true;
    }
    let warn = |why: &str| {
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(render = ?d.render, upscale = ?d.upscale, "FidelityFX dispatch left out: {why}");
        }
    };
    // Checked before anything is recorded: an invalid command would fail
    // the whole host list at its close (the first D1 run, 2026-11-28).
    let (Some(color), Some(output)) =
        (crate::resource::host_resource(d.color.resource), crate::resource::host_resource(d.output.resource))
    else {
        warn("no host texture for the colour or the output");
        return false;
    };
    // SAFETY: live textures.
    let (cd, od) = unsafe { (color.GetDesc(), output.GetDesc()) };
    if od.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
        warn("the output's host texture takes no unordered access");
        return false;
    }
    if cd.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 != 0 {
        warn("the colour's host texture takes no shader view");
        return false;
    }
    if cd.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || od.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D {
        warn("the colour or the output is not a 2D texture");
        return false;
    }
    if typeless(view_format(cd.Format)) || typeless(view_format(od.Format)) {
        warn("a format this pass has no view for");
        return false;
    }
    // Sizes inside the textures, whatever the title passed.
    let render = [
        d.render.width.clamp(1, cd.Width.min(16384) as u32),
        d.render.height.clamp(1, cd.Height.min(16384)),
    ];
    let out = [
        if d.upscale.width > 0 { d.upscale.width.min(od.Width.min(16384) as u32) } else { od.Width.min(16384) as u32 },
        if d.upscale.height > 0 { d.upscale.height.min(od.Height.min(16384)) } else { od.Height.min(16384) },
    ];
    let mut done = false;
    crate::list::with_state(title_list, |list, state| {
        // SAFETY: a plain query of an open list.
        let kind = unsafe { list.list.GetType() };
        if kind != D3D12_COMMAND_LIST_TYPE_DIRECT && kind != D3D12_COMMAND_LIST_TYPE_COMPUTE {
            warn("the title's list is neither a direct nor a compute list");
            return;
        }
        let (Some(color), Some(output)) = (
            ready(list, d.color.resource, NON_PIXEL_SHADER_RESOURCE, false),
            ready(list, d.output.resource, UNORDERED_ACCESS, true),
        ) else {
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 4 {
                tracing::warn!("FidelityFX dispatch: no host texture for the colour or the output, left out");
            }
            return;
        };
        // `VICTORY_DLSS=1` (`crate::streamline`): DLSS in place of the scale.
        if mode == 0 && crate::streamline::ready() {
            if let (Some(depth), Some(motion)) = (
                ready(list, d.depth.resource, NON_PIXEL_SHADER_RESOURCE, false),
                ready(list, d.motion.resource, NON_PIXEL_SHADER_RESOURCE, false),
            ) {
                let legal = |t: &ID3D12Resource, s| crate::host::legal_state(t, s);
                let textures = crate::streamline::Textures {
                    colour: (color.clone(), legal(color, NON_PIXEL_SHADER_RESOURCE)),
                    depth: (depth.clone(), legal(depth, NON_PIXEL_SHADER_RESOURCE)),
                    motion: (motion.clone(), legal(motion, NON_PIXEL_SHADER_RESOURCE)),
                    output: (output.clone(), legal(output, UNORDERED_ACCESS)),
                };
                let camera = crate::streamline::plan::Camera {
                    jitter: [d.jitter.x, d.jitter.y],
                    motion_scale: [d.motion_scale.x, d.motion_scale.y],
                    render,
                    output: out,
                    near: d.near,
                    far: d.far,
                    fov_y: d.fov_y,
                    reset: d.reset != 0,
                    flags,
                };
                match crate::streamline::evaluate(&list.list, &textures, &camera, d.pre_exposure) {
                    Ok(()) => {
                        // Streamline set its own heaps, root signature and pipeline.
                        state.forget_host_bindings();
                        // Frame generation tags this frame's depth and motion vectors
                        // at the present after this list (`VICTORY_FRAMEGEN=1`).
                        crate::streamline::note(list, d.depth.resource, d.motion.resource, &camera);
                        probe_record(list, d, color, output, n);
                        done = true;
                        return;
                    }
                    Err(why) => warn(&format!("DLSS: {why}; the stand-in scale runs")),
                }
            } else {
                warn("DLSS: no host texture for the depth or the motion vectors; the stand-in scale runs");
            }
        }
        let Some(device) = host().map(|h| &h.device) else { return };
        let slot = pass.next.fetch_add(1, Ordering::Relaxed) % u64::from(RING);
        // SAFETY: our heap; slots of a ring far longer than the frames in
        // flight; live textures.
        let table = unsafe {
            let mut at = pass.views.GetCPUDescriptorHandleForHeapStart();
            at.ptr += (2 * slot * pass.step) as usize;
            let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: view_format(cd.Format),
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, PlaneSlice: 0, ResourceMinLODClamp: 0.0 },
                },
            };
            device.CreateShaderResourceView(color, Some(&raw const srv), at);
            at.ptr += pass.step as usize;
            let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: view_format(od.Format),
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
            };
            device.CreateUnorderedAccessView(output, None, Some(&raw const uav), at);
            let mut gpu = pass.views.GetGPUDescriptorHandleForHeapStart();
            gpu.ptr += 2 * slot * pass.step;
            gpu
        };
        let words: [u32; 9] = [
            render[0],
            render[1],
            out[0],
            out[1],
            (cd.Width as f32).to_bits(),
            (cd.Height as f32).to_bits(),
            d.jitter.x.to_bits(),
            d.jitter.y.to_bits(),
            mode,
        ];
        list.keep(&pass.views);
        let l = &list.list;
        // SAFETY: an open list; the textures are in the states set above.
        unsafe {
            l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
            l.SetComputeRootSignature(&pass.root);
            l.SetPipelineState(&pass.pipeline);
            l.SetComputeRoot32BitConstants(0, 9, words.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, table);
            l.Dispatch(out[0].div_ceil(8), out[1].div_ceil(8), 1);
        }
        probe_record(list, d, color, output, n);
        // The title's next draw or dispatch sets its own heaps, root
        // signature and pipeline again.
        state.forget_host_bindings();
        done = true;
    });
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_as_fsr() {
        assert_eq!(ratio(3), Some(2.0));
        assert_eq!(phase_count(960, 1920), 32);
        assert_eq!(phase_count(1920, 1920), 8);
        let (x, y) = jitter(0, 8);
        assert!((x - 0.0).abs() < 1e-6 && (y - (1.0 / 3.0 - 0.5)).abs() < 1e-6);
    }
}
