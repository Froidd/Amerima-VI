//! `XboxBvhBuilder.dll`, the console's ray-tracing structure builder, logged and forwarded
//! (diagnostics, `VICTORY_BVH_WRAP=1`).
//!
//! The title builds its ray-tracing structures through seven exports of that DLL (checked
//! against the title's import table): the builder object's constructor and destructor,
//! `Set64BitMortonCodes`, `GetRaytracingAccelerationStructurePrebuildInfo`,
//! `BuildRaytracingAccelerationStructureBatched2X`, `CopyRaytracingAccelerationStructure` and
//! `RehydrateRaytracingAccelerationStructureBatched2X`. The DLL records the work on the
//! title's command list as dispatches of its own 52 compute programs, which run here
//! translated (`VICTORY_BVH_BUILDER`, `victory_gpu::pipeline`). With this module on, the
//! title's imports of those seven bind here first (our resolver asks these modules before
//! the title's DLLs), the DLL is still mapped ([`wraps`]), and every call is logged with its
//! arguments decoded and then passed to the DLL's own export unchanged.
//!
//! What one run with it says: how many structures the title builds and updates a frame
//! against how many it rehydrates from shipped data, bottom or top level, of how many
//! geometries, triangles and instances, the sizes the builder asks for, where the results go,
//! and which results the title asks to have written back (postbuild information: compacted
//! sizes the CPU may read). Only counts, sizes, flags and addresses are logged, never what
//! the memory holds. The first [`DETAILED`] calls of each export are logged in full (the
//! first [`ELEMENTS`] elements of a batch one by one); after that a line of running totals
//! at most every [`TOTALS_EVERY`].
//!
//! The descriptions' layouts are the public D3D12 ones where the Xbox ones extend them, and
//! for the Xbox ones as recovered from the DLL by the study of ubiquitarianism/leonida
//! (`docs/xdxr.md`, `runtime/src/xdxr_descs.h`, GPL-3.0-or-later; nothing of theirs is used
//! but the offsets):
//!
//! - `D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS` (0x18 bytes): type (0 top
//!   level, 1 bottom level), flags (bit 0 allow update, 1 allow compaction, 2 prefer fast
//!   trace, 3 prefer fast build, 4 minimize memory, 5 perform update), the number of
//!   descriptions, their layout (0 an array, 1 an array of pointers) and their address
//!   (instance descriptions in GPU memory for a top level; geometry descriptions in CPU
//!   memory for a bottom level).
//! - `D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC` (0x30): the destination, the
//!   inputs at 0x08, the source (an update's or a rehydration's) at 0x20, scratch at 0x28.
//! - `..._BATCHED_DESC2` (0x50): that, then the number of postbuild descriptions at 0x30, their
//!   address at 0x38 (16 bytes each: destination, type at 8: 0 compacted size, 1 tools
//!   visualization, 2 serialization, 3 current size, 0x10 offline statistics), and the XDXR
//!   stream description at 0x40 (its size in bytes, its address: builder settings).
//! - `D3D12_RAYTRACING_GEOMETRY_DESC` (0x38): type (0 triangles, 1 boxes), flags; triangles:
//!   transform 0x08, index format 0x10, vertex format 0x14, index count 0x18, vertex count
//!   0x1c, index buffer 0x20, vertex buffer 0x28 and its stride 0x30; boxes: their count 0x08.
//! - `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO`: three u64, the largest result,
//!   the scratch for a build, the scratch for an update.
//!
//! The rehydration's last argument (an array of 64-bit values, one per element as the
//! signature reads) is not documented anywhere we know: logged as numbers.
//!
//! The DLL reports a bad description by throwing a C++ exception through its caller; the
//! forwarding functions use the `system-unwind` ABI so that such an exception passes through
//! them to the title as it would without them.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::{HleExport, HleModule};

/// The DLL this module wraps (as the import names it, lower case).
const DLL: &str = "xboxbvhbuilder.dll";
/// Calls of each export logged in full.
const DETAILED: u64 = 8;
/// Elements of a batch logged one by one in a detailed call.
const ELEMENTS: usize = 6;
/// The interval of the running totals.
const TOTALS_EVERY: Duration = Duration::from_secs(10);
/// Geometry descriptions read per element for the triangle count (a description list longer
/// than this is counted as far as this).
const GEOMETRIES: usize = 4096;

/// The exports, by the names the title imports, in the order of [`Calls`].
const NAMES: [&str; 7] = [
    "??0XboxBvhBuilder@@QEAA@PEAUID3D12Device11@@_N@Z",
    "??1XboxBvhBuilder@@QEAA@XZ",
    "?Set64BitMortonCodes@XboxBvhBuilder@@QEAAX_N@Z",
    "?GetRaytracingAccelerationStructurePrebuildInfo@XboxBvhBuilder@@QEAAXPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS@@PEBUD3D12XBOX_XDXR_STREAM_DESC@@PEAUD3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO@@@Z",
    "?BuildRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList6@@IPEBUD3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_BATCHED_DESC2@@@Z",
    "?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@_K1W4D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE@@@Z",
    "?RehydrateRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@QEAAJPEAUID3D12GraphicsCommandList8@@IPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@PEB_K@Z",
];

/// The short names of [`NAMES`], for the log.
const SHORT: [&str; 7] = ["construct", "destruct", "Set64BitMortonCodes", "PrebuildInfo", "BuildBatched2X", "Copy", "RehydrateBatched2X"];

/// Whether the wrapper is on (`VICTORY_BVH_WRAP=1`, diagnostics builds).
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| cfg!(feature = "diagnostics") && std::env::var_os("VICTORY_BVH_WRAP").is_some_and(|v| v == "1"))
}

/// Whether `dll` is a title DLL this module wraps: it is mapped and bound as any title DLL,
/// though this module serves its exports.
pub fn wraps(dll: &str) -> bool {
    on() && dll.eq_ignore_ascii_case(DLL)
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |s| u32::from_le_bytes(s.try_into().expect("4 bytes")))
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8).map_or(0, |s| u64::from_le_bytes(s.try_into().expect("8 bytes")))
}

/// `D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Inputs {
    /// 0 top level, 1 bottom level.
    pub kind: u32,
    pub flags: u32,
    pub count: u32,
    /// 0 an array, 1 an array of pointers.
    pub layout: u32,
    pub descs: u64,
}

impl Inputs {
    pub(crate) fn of(b: &[u8]) -> Inputs {
        Inputs { kind: u32_at(b, 0), flags: u32_at(b, 4), count: u32_at(b, 8), layout: u32_at(b, 12), descs: u64_at(b, 16) }
    }

    fn top(&self) -> bool {
        self.kind == 0
    }

    /// `PERFORM_UPDATE`: a refit of the source structure.
    fn update(&self) -> bool {
        self.flags & 0x20 != 0
    }

    /// The flags by name.
    fn flag_names(&self) -> String {
        const NAMES: [&str; 6] = ["allow-update", "allow-compaction", "fast-trace", "fast-build", "minimize-memory", "perform-update"];
        let mut out: Vec<String> = (0..6).filter(|b| self.flags >> b & 1 != 0).map(|b| NAMES[b].to_owned()).collect();
        if self.flags >> 6 != 0 {
            out.push(format!("{:#x}", self.flags & !0x3f));
        }
        if out.is_empty() { "none".to_owned() } else { out.join("+") }
    }
}

/// One element of a build or rehydration: `D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC`,
/// and for a batched build its postbuild and stream descriptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Element {
    pub dest: u64,
    pub inputs: Inputs,
    pub source: u64,
    pub scratch: u64,
    pub postbuilds: u32,
    pub postbuild_descs: u64,
    pub stream_bytes: u64,
    pub stream: u64,
}

impl Element {
    /// A public build description (0x30 bytes, a rehydration's element).
    pub(crate) fn plain(b: &[u8]) -> Element {
        Element { dest: u64_at(b, 0), inputs: Inputs::of(b.get(8..0x20).unwrap_or(&[])), source: u64_at(b, 0x20), scratch: u64_at(b, 0x28), ..Element::default() }
    }

    /// A `BATCHED_DESC2` (0x50 bytes).
    pub(crate) fn batched(b: &[u8]) -> Element {
        Element {
            postbuilds: u32_at(b, 0x30),
            postbuild_descs: u64_at(b, 0x38),
            stream_bytes: u64_at(b, 0x40),
            stream: u64_at(b, 0x48),
            ..Element::plain(b)
        }
    }
}

/// A postbuild description: where the information goes and which (`InfoType`).
pub(crate) fn postbuild(b: &[u8]) -> (u64, u32) {
    (u64_at(b, 0), u32_at(b, 8))
}

/// What a bottom level's geometry descriptions add up to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Geometry {
    pub triangle_sets: u32,
    pub box_sets: u32,
    pub triangles: u64,
    pub vertices: u64,
    pub boxes: u64,
    /// Triangle sets with an index buffer, with a transform.
    pub indexed: u32,
    pub transformed: u32,
    /// The vertex formats seen (DXGI numbers), the first four.
    pub vertex_formats: [u32; 4],
}

impl Geometry {
    /// Adds one `D3D12_RAYTRACING_GEOMETRY_DESC` (0x38 bytes).
    pub(crate) fn add(&mut self, b: &[u8]) {
        match u32_at(b, 0) {
            0 => {
                self.triangle_sets += 1;
                let (index_format, vertex_format) = (u32_at(b, 0x10), u32_at(b, 0x14));
                let (indices, vertices) = (u32_at(b, 0x18), u32_at(b, 0x1c));
                let indexed = index_format != 0 && u64_at(b, 0x20) != 0;
                self.indexed += u32::from(indexed);
                self.transformed += u32::from(u64_at(b, 0x08) != 0);
                self.vertices += u64::from(vertices);
                self.triangles += u64::from(if indexed { indices } else { vertices }) / 3;
                if !self.vertex_formats.contains(&vertex_format)
                    && let Some(free) = self.vertex_formats.iter_mut().find(|f| **f == 0)
                {
                    *free = vertex_format;
                }
            }
            1 => {
                self.box_sets += 1;
                self.boxes += u64_at(b, 0x08);
            }
            _ => {}
        }
    }
}

/// Running totals since the start.
#[derive(Debug, Default)]
struct Totals {
    calls: [u64; 7],
    built: u64,
    built_top: u64,
    updated: u64,
    rehydrated: u64,
    rehydrated_top: u64,
    triangles: u64,
    instances: u64,
    /// Postbuild requests by type 0..3, and others.
    postbuilds: [u64; 5],
    with_stream: u64,
    /// The largest result and scratch the prebuild calls answered, and their sum.
    largest_result: u64,
    largest_scratch: u64,
    result_bytes: u64,
    copies_by_mode: [u64; 5],
    last: Option<Instant>,
}

static TOTALS: Mutex<Totals> = Mutex::new(Totals {
    calls: [0; 7],
    built: 0,
    built_top: 0,
    updated: 0,
    rehydrated: 0,
    rehydrated_top: 0,
    triangles: 0,
    instances: 0,
    postbuilds: [0; 5],
    with_stream: 0,
    largest_result: 0,
    largest_scratch: 0,
    result_bytes: 0,
    copies_by_mode: [0; 5],
    last: None,
});

fn totals() -> std::sync::MutexGuard<'static, Totals> {
    TOTALS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Counts a call of export `n`; whether it is logged in full.
fn count(n: usize) -> bool {
    let mut t = totals();
    t.calls[n] += 1;
    t.calls[n] <= DETAILED
}

/// The running totals, at most every [`TOTALS_EVERY`] (`force`: now).
fn report(force: bool) {
    let mut t = totals();
    let now = Instant::now();
    if !force && t.last.is_some_and(|l| now - l < TOTALS_EVERY) {
        return;
    }
    if t.last.is_none() && !force {
        t.last = Some(now);
        return;
    }
    t.last = Some(now);
    tracing::info!(
        frame = frame(),
        calls = ?SHORT.iter().zip(t.calls).map(|(n, c)| format!("{n} {c}")).collect::<Vec<_>>(),
        built = t.built,
        built_top = t.built_top,
        updated = t.updated,
        rehydrated = t.rehydrated,
        rehydrated_top = t.rehydrated_top,
        triangles = t.triangles,
        instances = t.instances,
        postbuilds_compacted_tools_serialized_current_other = ?t.postbuilds,
        with_stream = t.with_stream,
        largest_result = t.largest_result,
        largest_scratch = t.largest_scratch,
        prebuild_result_bytes = t.result_bytes,
        copies_by_mode = ?t.copies_by_mode,
        "XboxBvhBuilder totals"
    );
}

fn frame() -> u64 {
    victory_gpu::frame::current()
}

/// The DLL's export `n`, found once.
#[cfg(windows)]
fn real(n: usize) -> usize {
    use std::sync::OnceLock;
    static FOUND: [OnceLock<usize>; 7] = [const { OnceLock::new() }; 7];
    *FOUND[n].get_or_init(|| {
        let Some(base) = crate::runtime::image_named(DLL) else {
            panic!("{DLL} is not mapped: the wrapper has nothing to forward to");
        };
        let name = std::ffi::CString::new(NAMES[n]).expect("no NUL");
        // SAFETY: a module handle of a mapped image, a NUL-terminated name.
        let f = unsafe { windows_sys::Win32::System::LibraryLoader::GetProcAddress(base as _, name.as_ptr().cast()) };
        f.map(|f| f as usize).unwrap_or_else(|| panic!("{DLL} has no export {}", NAMES[n]))
    })
}

/// `len` bytes at `p`, or none for a null pointer.
///
/// # Safety
/// A non-null `p` must point at `len` readable bytes.
unsafe fn bytes<'a>(p: *const u8, len: usize) -> &'a [u8] {
    if p.is_null() {
        &[]
    } else {
        // SAFETY: as the caller promises.
        unsafe { std::slice::from_raw_parts(p, len) }
    }
}

/// The geometry a bottom level's inputs describe (the descriptions are CPU memory the title
/// hands the DLL, which reads them too).
///
/// # Safety
/// `inputs.descs` must hold `inputs.count` descriptions in its layout, as the DLL needs.
unsafe fn geometry(inputs: &Inputs) -> Geometry {
    let mut g = Geometry::default();
    if inputs.top() || inputs.descs == 0 {
        return g;
    }
    for k in 0..(inputs.count as usize).min(GEOMETRIES) {
        let at = if inputs.layout == 1 {
            // SAFETY: an array of `count` pointers.
            unsafe { *(inputs.descs as *const u64).add(k) }
        } else {
            inputs.descs + 0x38 * k as u64
        };
        // SAFETY: a description of 0x38 bytes, as the caller promises.
        g.add(unsafe { bytes(at as *const u8, 0x38) });
    }
    g
}

/// Logs an element and adds it to the totals (`rehydrated`: of a rehydration).
///
/// # Safety
/// The element's description and postbuild pointers must be what the DLL may read.
unsafe fn note_element(call: u64, k: usize, e: &Element, detailed: bool, rehydrated: bool, extra: Option<u64>) {
    // SAFETY: as the caller promises.
    let g = unsafe { geometry(&e.inputs) };
    let mut posts = Vec::new();
    for p in 0..(e.postbuilds as usize).min(16) {
        // SAFETY: `postbuilds` descriptions of 16 bytes.
        let b = unsafe { bytes((e.postbuild_descs as *const u8).wrapping_add(16 * p), 16) };
        posts.push(postbuild(b));
    }
    {
        let mut t = totals();
        if rehydrated {
            t.rehydrated += 1;
            t.rehydrated_top += u64::from(e.inputs.top());
        } else {
            t.built += 1;
            t.built_top += u64::from(e.inputs.top());
            t.updated += u64::from(e.inputs.update());
        }
        t.triangles += g.triangles;
        if e.inputs.top() {
            t.instances += u64::from(e.inputs.count);
        }
        for &(_, kind) in &posts {
            t.postbuilds[(kind as usize).min(4)] += 1;
        }
        t.with_stream += u64::from(e.stream_bytes != 0);
    }
    if !detailed || k >= ELEMENTS {
        return;
    }
    tracing::info!(
        call,
        element = k,
        level = if e.inputs.top() { "top" } else { "bottom" },
        flags = %e.inputs.flag_names(),
        descs = e.inputs.count,
        layout = e.inputs.layout,
        dest = format_args!("{:#x}", e.dest),
        source = format_args!("{:#x}", e.source),
        scratch = format_args!("{:#x}", e.scratch),
        triangle_sets = g.triangle_sets,
        triangles = g.triangles,
        vertices = g.vertices,
        indexed = g.indexed,
        transformed = g.transformed,
        box_sets = g.box_sets,
        vertex_formats = ?g.vertex_formats,
        postbuild = ?posts.iter().map(|(d, k)| format!("{k:#x} to {d:#x}")).collect::<Vec<_>>(),
        stream_bytes = e.stream_bytes,
        extra = ?extra.map(|x| format!("{x:#x}")),
        "{}",
        if rehydrated { "XboxBvhBuilder rehydrates" } else { "XboxBvhBuilder builds" }
    );
}

#[cfg(windows)]
mod exports {
    use std::ffi::c_void;

    use super::*;

    pub(super) extern "system-unwind" fn construct(this: *mut c_void, device: *mut c_void, flag: bool) -> *mut c_void {
        if count(0) {
            tracing::info!(this = ?this, device = ?device, flag, "XboxBvhBuilder constructed");
        }
        // SAFETY: the DLL's export of this signature.
        let f: extern "system-unwind" fn(*mut c_void, *mut c_void, bool) -> *mut c_void = unsafe { std::mem::transmute(real(0)) };
        f(this, device, flag)
    }

    pub(super) extern "system-unwind" fn destruct(this: *mut c_void) {
        if count(1) {
            tracing::info!(this = ?this, "XboxBvhBuilder destroyed");
        }
        report(true);
        // SAFETY: the DLL's export of this signature.
        let f: extern "system-unwind" fn(*mut c_void) = unsafe { std::mem::transmute(real(1)) };
        f(this);
    }

    pub(super) extern "system-unwind" fn morton(this: *mut c_void, on: bool) {
        if count(2) {
            tracing::info!(this = ?this, on, "XboxBvhBuilder Set64BitMortonCodes");
        }
        // SAFETY: the DLL's export of this signature.
        let f: extern "system-unwind" fn(*mut c_void, bool) = unsafe { std::mem::transmute(real(2)) };
        f(this, on);
    }

    pub(super) extern "system-unwind" fn prebuild(this: *mut c_void, inputs: *const u8, stream: *const u8, info: *mut u64) {
        // SAFETY: the DLL's export of this signature.
        let f: extern "system-unwind" fn(*mut c_void, *const u8, *const u8, *mut u64) = unsafe { std::mem::transmute(real(3)) };
        f(this, inputs, stream, info);
        let detailed = count(3);
        // SAFETY: what the title passed the DLL, which read and wrote it.
        let (i, s, r) = unsafe { (Inputs::of(bytes(inputs, 0x18)), bytes(stream, 16), bytes(info.cast_const().cast(), 24)) };
        let (result, scratch, update) = (u64_at(r, 0), u64_at(r, 8), u64_at(r, 16));
        {
            let mut t = totals();
            t.largest_result = t.largest_result.max(result);
            t.largest_scratch = t.largest_scratch.max(scratch);
            t.result_bytes += result;
        }
        if detailed {
            // SAFETY: as above.
            let g = unsafe { geometry(&i) };
            tracing::info!(
                frame = frame(),
                level = if i.top() { "top" } else { "bottom" },
                flags = %i.flags_text(),
                descs = i.count,
                triangles = g.triangles,
                stream_bytes = u64_at(s, 0),
                result,
                scratch,
                update_scratch = update,
                "XboxBvhBuilder prebuild information"
            );
        }
        report(false);
    }

    pub(super) extern "system-unwind" fn build(this: *mut c_void, list: *mut c_void, n: u32, descs: *const u8) {
        let detailed = count(4);
        let call = totals().calls[4];
        if detailed {
            tracing::info!(frame = frame(), call, list = ?list, elements = n, "XboxBvhBuilder BuildRaytracingAccelerationStructureBatched2X");
        }
        for k in 0..n as usize {
            // SAFETY: `n` descriptions of 0x50 bytes, which the DLL reads.
            let e = Element::batched(unsafe { bytes(descs.wrapping_add(0x50 * k), 0x50) });
            // SAFETY: as above.
            unsafe { note_element(call, k, &e, detailed, false, None) };
        }
        report(false);
        // SAFETY: the DLL's export of this signature.
        let f: extern "system-unwind" fn(*mut c_void, *mut c_void, u32, *const u8) = unsafe { std::mem::transmute(real(4)) };
        f(this, list, n, descs);
    }

    pub(super) extern "system-unwind" fn copy(this: *mut c_void, list: *mut c_void, dest: u64, source: u64, mode: u32) {
        let detailed = count(5);
        totals().copies_by_mode[(mode as usize).min(4)] += 1;
        if detailed {
            // modes: 0 clone, 1 compact, 2 visualization, 3 serialize, 4 deserialize
            tracing::info!(frame = frame(), list = ?list, dest = format_args!("{dest:#x}"), source = format_args!("{source:#x}"), mode, "XboxBvhBuilder CopyRaytracingAccelerationStructure");
        }
        // SAFETY: the DLL's export of this signature.
        let f: extern "system-unwind" fn(*mut c_void, *mut c_void, u64, u64, u32) = unsafe { std::mem::transmute(real(5)) };
        f(this, list, dest, source, mode);
    }

    pub(super) extern "system-unwind" fn rehydrate(this: *mut c_void, list: *mut c_void, n: u32, descs: *const u8, extra: *const u64) -> i32 {
        let detailed = count(6);
        let call = totals().calls[6];
        if detailed {
            tracing::info!(frame = frame(), call, list = ?list, elements = n, extra = ?extra, "XboxBvhBuilder RehydrateRaytracingAccelerationStructureBatched2X");
        }
        for k in 0..n as usize {
            // SAFETY: `n` descriptions of 0x30 bytes, which the DLL reads.
            let e = Element::plain(unsafe { bytes(descs.wrapping_add(0x30 * k), 0x30) });
            // SAFETY: one value per element, as the signature reads (not documented).
            let x = (!extra.is_null()).then(|| unsafe { *extra.add(k) });
            // SAFETY: as above.
            unsafe { note_element(call, k, &e, detailed, true, x) };
        }
        report(false);
        // SAFETY: the DLL's export of this signature.
        let f: extern "system-unwind" fn(*mut c_void, *mut c_void, u32, *const u8, *const u64) -> i32 = unsafe { std::mem::transmute(real(6)) };
        let hr = f(this, list, n, descs, extra);
        if detailed || hr != 0 {
            tracing::info!(call, hr = format_args!("{hr:#x}"), "XboxBvhBuilder rehydration returns");
        }
        hr
    }
}

impl Inputs {
    fn flags_text(&self) -> String {
        format!("{:#x} {}", self.flags, self.flag_names())
    }
}

pub(crate) fn module() -> HleModule {
    #[cfg(windows)]
    let addresses: [usize; 7] = [
        exports::construct as *const () as usize,
        exports::destruct as *const () as usize,
        exports::morton as *const () as usize,
        exports::prebuild as *const () as usize,
        exports::build as *const () as usize,
        exports::copy as *const () as usize,
        exports::rehydrate as *const () as usize,
    ];
    #[cfg(not(windows))]
    let addresses = [0usize; 7];
    HleModule {
        name: "bvh",
        dlls: &[DLL],
        exports: NAMES.iter().zip(addresses).map(|(&name, address)| HleExport { name, address }).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put32(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put64(b: &mut [u8], at: usize, v: u64) {
        b[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn a_batched_build_element_decodes_at_the_recovered_offsets() {
        let mut b = [0u8; 0x50];
        put64(&mut b, 0x00, 0x2_0000_0100); // destination
        put32(&mut b, 0x08, 1); // bottom level
        put32(&mut b, 0x0c, 0x21); // allow update, perform update
        put32(&mut b, 0x10, 3); // three geometries
        put32(&mut b, 0x14, 0); // an array
        put64(&mut b, 0x18, 0x1234_5678);
        put64(&mut b, 0x20, 0x2_0000_0100); // source: updated in place
        put64(&mut b, 0x28, 0x3_0000_0000); // scratch
        put32(&mut b, 0x30, 2);
        put64(&mut b, 0x38, 0xabc0);
        put64(&mut b, 0x40, 32);
        put64(&mut b, 0x48, 0xdef0);
        let e = Element::batched(&b);
        assert_eq!(e.dest, 0x2_0000_0100);
        assert_eq!(e.inputs, Inputs { kind: 1, flags: 0x21, count: 3, layout: 0, descs: 0x1234_5678 });
        assert!(!e.inputs.top() && e.inputs.update());
        assert_eq!(e.inputs.flag_names(), "allow-update+perform-update");
        assert_eq!((e.source, e.scratch), (0x2_0000_0100, 0x3_0000_0000));
        assert_eq!((e.postbuilds, e.postbuild_descs, e.stream_bytes, e.stream), (2, 0xabc0, 32, 0xdef0));
        // a rehydration's element is the public 0x30 bytes: nothing after them is read
        let p = Element::plain(&b[..0x30]);
        assert_eq!((p.dest, p.inputs, p.source, p.scratch), (e.dest, e.inputs, e.source, e.scratch));
        assert_eq!((p.postbuilds, p.stream_bytes), (0, 0));
        let mut q = [0u8; 16];
        put64(&mut q, 0, 0x4_0000_0040);
        put32(&mut q, 8, 0);
        assert_eq!(postbuild(&q), (0x4_0000_0040, 0));
    }

    #[test]
    fn geometry_descriptions_add_up_to_triangles_and_boxes() {
        let mut g = Geometry::default();
        // 300 indices of 16 bits over 120 float3 vertices, with a transform
        let mut t = [0u8; 0x38];
        put32(&mut t, 0x00, 0);
        put64(&mut t, 0x08, 0x9000);
        put32(&mut t, 0x10, 57); // DXGI_FORMAT_R16_UINT
        put32(&mut t, 0x14, 6); // DXGI_FORMAT_R32G32B32_FLOAT
        put32(&mut t, 0x18, 300);
        put32(&mut t, 0x1c, 120);
        put64(&mut t, 0x20, 0xa000);
        g.add(&t);
        // 90 vertices without indices: 30 triangles, half floats
        let mut u = [0u8; 0x38];
        put32(&mut u, 0x14, 10); // DXGI_FORMAT_R16G16B16A16_FLOAT
        put32(&mut u, 0x1c, 90);
        g.add(&u);
        // 7 boxes
        let mut a = [0u8; 0x38];
        put32(&mut a, 0x00, 1);
        put64(&mut a, 0x08, 7);
        g.add(&a);
        assert_eq!((g.triangle_sets, g.box_sets), (2, 1));
        assert_eq!((g.triangles, g.vertices, g.boxes), (130, 210, 7));
        assert_eq!((g.indexed, g.transformed), (1, 1));
        assert_eq!(g.vertex_formats, [6, 10, 0, 0]);
    }

    #[test]
    fn the_geometry_of_inputs_follows_their_layout() {
        let mut t = [0u8; 0x38 * 2];
        for k in 0..2 {
            put32(&mut t, 0x38 * k + 0x1c, 30);
        }
        let array = Inputs { kind: 1, flags: 0, count: 2, layout: 0, descs: t.as_ptr() as u64 };
        // SAFETY: two descriptions there.
        assert_eq!(unsafe { geometry(&array) }.triangles, 20);
        let pointers = [t.as_ptr() as u64 + 0x38, t.as_ptr() as u64];
        let by_pointer = Inputs { layout: 1, descs: pointers.as_ptr() as u64, ..array };
        // SAFETY: two pointers to descriptions.
        assert_eq!(unsafe { geometry(&by_pointer) }.triangles, 20);
        // a top level's descriptions are instances in GPU memory: not read
        let top = Inputs { kind: 0, ..array };
        // SAFETY: nothing is read.
        assert_eq!(unsafe { geometry(&top) }, Geometry::default());
    }

    #[test]
    fn the_module_serves_the_seven_exports_the_title_imports() {
        let m = module();
        assert!(m.serves("XboxBvhBuilder.dll"));
        assert_eq!(m.exports.len(), 7);
        assert!(m.exports.iter().all(|e| e.name.contains("XboxBvhBuilder@@")));
    }
}
