//! Indirect execution's arguments, bounded before the GPU reads them. The
//! title's own compute passes write most of them; a pass we drop or
//! translate wrongly leaves whatever the memory held, and a draw of four
//! billion vertices or a dispatch past the host's limits runs until the
//! host resets the display driver. So every record is clamped on the GPU,
//! just before its execution, by a compute shader of ours (HLSL compiled by
//! the system's compiler; a 5.1 shader with its root signature inside).
//!
//! A dispatch or mesh dispatch with more than 65,535 groups in a dimension
//! runs empty rather than clamped: that is past the API's limit on the
//! console too, so the record is garbage, and clamped it was a full-size
//! dispatch of garbage (a mesh dispatch of 65,535 groups of garbage
//! triangles hung an RTX 5080 for good). These records are counted
//! ([`take_rejected`]) and logged.
//!
//! Each list also has a budget (2^27 vertex instances or threads, groups
//! counted as 64 threads, mesh groups as 128): records past it run empty,
//! so a list of thousands of garbage records cannot run for seconds
//! either.
//!
//! shortcut: the bounds (2^24 vertices, 2^26 vertex instances, 2^20 groups
//! per dispatch, one-dimensional mesh dispatches, the budget) cut
//! legitimate work beyond them; raise them if the title needs more.

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::host::{BUFFER_READ, BUFFER_WRITE, HostList, host};

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), UAV(u0), UAV(u1), UAV(u2)"
// scaled: for dispatches of a shader that runs a host group per console
// wave, the waves per group (low 8 bits; 0 or 1: none) and where in
// `scaled_args` the records with x multiplied by it go (the other bits).
cbuffer Record : register(b0) { uint kind; uint stride; uint records; uint scaled; };
RWByteAddressBuffer args : register(u0);
// Word 0: the list's work so far (vertex instances, threads): past the
// budget, records run empty. Word 1: records past the API's limits, which
// run empty too.
RWByteAddressBuffer budget : register(u1);
RWByteAddressBuffer scaled_args : register(u2);
static const uint BUDGET = 1u << 27;
// Groups of one dispatch; more run empty.
static const uint GROUPS = 1u << 20;
// Groups in one dimension, the API's limit.
static const uint DIMENSION = 65535;
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= records) return;
    uint at = id.x * stride;
    uint waves = max(scaled & 0xFF, 1u);
    uint3 groups = uint3(0, 0, 0);
    uint cost;
    if (kind <= 1) {
        // Draws: vertex or index count, then instances.
        uint count = min(args.Load(at), 1u << 24);
        uint instances = min(args.Load(at + 4), (1u << 26) / max(count, 1u));
        cost = count * instances;
        args.Store2(at, uint2(count, instances));
    } else if (kind == 2) {
        uint3 g = args.Load3(at);
        if (any(g > DIMENSION)) {
            budget.InterlockedAdd(4, 1);
            g = uint3(0, 0, 0);
        }
        // x * y fits 32 bits; the whole count may not.
        if (g.z != 0 && g.x * g.y > GROUPS / g.z) {
            g = uint3(0, 0, 0);
        }
        cost = g.x * g.y * g.z * 64 * waves;
        args.Store3(at, g);
        groups = g;
    } else {
        // Mesh dispatches: the console's are one-dimensional (y and z
        // are taken as at most 1, whatever they hold).
        uint3 g = args.Load3(at);
        if (g.x > DIMENSION) {
            budget.InterlockedAdd(4, 1);
            g.x = 0;
        }
        g = uint3(g.x, min(g.y, 1u), min(g.z, 1u));
        cost = g.x * g.y * g.z * 128;
        args.Store3(at, g);
    }
    uint before;
    budget.InterlockedAdd(0, cost, before);
    if (before >= BUDGET || before + cost > BUDGET) {
        // Draws keep their layout with no vertices; groups become zero.
        args.Store(at, 0);
        groups.x = 0;
    }
    if (kind == 2 && waves > 1) {
        // The host's groups: one for each console wave, along x. Past the
        // API's limit they run empty, as the console's own would.
        groups.x *= waves;
        if (groups.x > DIMENSION) {
            budget.InterlockedAdd(4, 1);
            groups = uint3(0, 0, 0);
        }
        scaled_args.Store3((scaled >> 8) + id.x * 12, groups);
    }
}
"#;

/// Where `dxcompiler.dll` is looked for: `VICTORY_DXC` (the DLL or its
/// folder), beside the `dxil.dll` shader validation uses (the SDK ships them
/// together), then the executable's folder and System32.
fn dxc_library() -> windows::core::Result<windows::Win32::Foundation::HMODULE> {
    use windows::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows::core::{HSTRING, w};
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("VICTORY_DXC").map(std::path::PathBuf::from) {
        paths.push(if p.is_dir() {
            p.join("dxcompiler.dll")
        } else {
            p
        });
    }
    if let Some(dir) = victory_shader::emit::validator::Validator::default_path()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    {
        paths.push(dir.join("dxcompiler.dll"));
    }
    for path in paths.iter().filter(|p| p.is_file()) {
        // SAFETY: a NUL-terminated path; its folder (dxil.dll) is searched first.
        if let Ok(m) = unsafe {
            LoadLibraryExW(
                &HSTRING::from(path.as_path()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        } {
            return Ok(m);
        }
    }
    // SAFETY: a bare name, searched only in the executable's folder and System32.
    unsafe {
        LoadLibraryExW(
            w!("dxcompiler.dll"),
            None,
            LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
}

/// Compiles a compute shader with DXC (see [`dxc_library`]).
fn dxc_compile(source: &str) -> windows::core::Result<Vec<u8>> {
    dxc_compile_as(source, windows::core::w!("cs_6_0"))
}

/// Compiles `source`'s `main` for `profile` (`cs_6_0`, `gs_6_0`, ...)
/// with DXC (see [`dxc_library`]).
pub(crate) fn dxc_compile_as(
    source: &str,
    profile: windows::core::PCWSTR,
) -> windows::core::Result<Vec<u8>> {
    use windows::Win32::Graphics::Direct3D::Dxc::*;
    use windows::Win32::System::LibraryLoader::GetProcAddress;
    use windows::core::{Interface, w};
    type Create = unsafe extern "system" fn(
        *const windows::core::GUID,
        *const windows::core::GUID,
        *mut *mut std::ffi::c_void,
    ) -> windows::core::HRESULT;
    // SAFETY: loading the compiler and calling its documented entry point with
    // out pointers of ours; the buffer and arguments outlive the calls.
    unsafe {
        let library = dxc_library()?;
        let create: Create = std::mem::transmute(
            GetProcAddress(library, s!("DxcCreateInstance"))
                .ok_or_else(windows::core::Error::from_thread)?,
        );
        let mut raw = std::ptr::null_mut();
        create(&CLSID_DxcCompiler, &IDxcCompiler3::IID, &mut raw).ok()?;
        let compiler = IDxcCompiler3::from_raw(raw);
        let buffer = DxcBuffer {
            Ptr: source.as_ptr().cast(),
            Size: source.len(),
            Encoding: DXC_CP_UTF8.0,
        };
        let arguments = [w!("-T"), profile, w!("-E"), w!("main"), w!("-O3")];
        let result: IDxcResult = compiler.Compile(&buffer, Some(&arguments), None)?;
        if let Err(e) = result.GetStatus()?.ok() {
            if let Ok(errors) = result.GetErrorBuffer() {
                let text = std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                );
                tracing::warn!("DXC: {}", String::from_utf8_lossy(text).trim());
            }
            return Err(e);
        }
        let blob = result.GetResult()?;
        Ok(
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
                .to_vec(),
        )
    }
}

/// Records past the API's limits run empty, since the last
/// [`take_rejected`].
static REJECTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Adds a finished list's count of records past the API's limits.
pub(crate) fn note_rejected(n: u32) {
    REJECTED.fetch_add(u64::from(n), std::sync::atomic::Ordering::Relaxed);
}

/// Records past the API's limits that ran empty since the last call.
pub(crate) fn take_rejected() -> u64 {
    REJECTED.swap(0, std::sync::atomic::Ordering::Relaxed)
}

struct Clamp {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Clamp {}
// SAFETY: as above.
unsafe impl Sync for Clamp {}

fn clamp() -> Option<&'static Clamp> {
    static CLAMP: std::sync::OnceLock<Option<Clamp>> = std::sync::OnceLock::new();
    CLAMP
        .get_or_init(|| match make() {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::warn!(error = %e, "no argument clamp: indirect execution dropped");
                None
            }
        })
        .as_ref()
}

fn make() -> windows::core::Result<Clamp> {
    let device = &host().ok_or_else(windows::core::Error::empty)?.device;
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            s!("clamp"),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    // Wine's d3dcompiler_47 (vkd3d-shader) rejects RWByteAddressBuffer loads:
    // then DXC (dxcompiler.dll; see `dxc_library` for where it is looked for) compiles
    // the same source as cs_6_0, root signature inside.
    let fallback;
    if let Err(e) = &compiled {
        if let Some(errors) = &errors {
            // SAFETY: the blob's own bytes.
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            tracing::info!(error = %e, "argument clamp: the system compiler refused it ({}); trying DXC", String::from_utf8_lossy(text).trim());
        }
        fallback = dxc_compile(SOURCE)
            .inspect_err(|e| tracing::warn!(error = %e, "argument clamp: DXC failed too"))?;
    } else {
        fallback = Vec::new();
    }
    // SAFETY: the blob's own bytes; the root signature is inside the shader.
    unsafe {
        let bytes = match (&compiled, &code) {
            (Ok(()), Some(code)) => std::slice::from_raw_parts(
                code.GetBufferPointer().cast::<u8>(),
                code.GetBufferSize(),
            ),
            _ => &fallback[..],
        };
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: bytes.as_ptr().cast(),
                BytecodeLength: bytes.len(),
            },
            ..Default::default()
        })?;
        Ok(Clamp { root, pso })
    }
}

/// Records, in `list`, the clamp of `records` records of `kind` (PC
/// argument numbering) `stride` bytes apart at host address `gpu` in
/// `buffer`, and leaves the buffer ready to be read as arguments. Replaces
/// the list's compute root signature and pipeline (callers bind theirs
/// after). False if the clamp is not available.
#[cfg(test)]
pub(crate) fn bound(
    list: &HostList,
    buffer: &ID3D12Resource,
    gpu: u64,
    record: (u32, u32, u32),
) -> bool {
    bound_scaled(list, buffer, gpu, record, 1).is_some()
}

/// Records the clamp as [`bound`] says, for records of a shader that runs
/// `waves` host groups along x for each of the console's (1 for any other
/// kind than dispatches, 2): the records to execute, as a buffer and the
/// offset in it. They are the title's own (`buffer` at `gpu`) when `waves`
/// is 1; else the clamp writes each with its x multiplied into the list's
/// scaled records, 12 bytes apart, and title memory keeps the console's
/// counts. `None` if the clamp is not available or the list has no room
/// for the records.
pub(crate) fn bound_scaled(
    list: &HostList,
    buffer: &ID3D12Resource,
    gpu: u64,
    (kind, stride, records): (u32, u32, u32),
    waves: u32,
) -> Option<(ID3D12Resource, u64)> {
    let (c, budget) = (clamp()?, list.budget()?);
    if !gpu.is_multiple_of(4) || !stride.is_multiple_of(4) {
        return None;
    }
    let scaled = if waves > 1 {
        if kind != 2 || waves > 0xFF {
            return None;
        }
        Some(list.scaled_records(records.checked_mul(12)?)?)
    } else {
        None
    };
    let l = &list.list;
    let word = scaled.as_ref().map_or(0, |(_, at)| waves | at << 8);
    let constants = [kind, stride, records, word];
    if let Some((out, _)) = &scaled {
        list.buffer_state(out, BUFFER_WRITE);
    }
    let out = match &scaled {
        // SAFETY: a live buffer.
        Some((out, _)) => unsafe { out.GetGPUVirtualAddress() },
        // Not written then; a root view must be set all the same.
        None => budget,
    };
    list.buffer_state(buffer, BUFFER_WRITE);
    // SAFETY: an open list; our root signature, pipeline and a live buffer
    // the caller's list holds.
    unsafe {
        // Earlier shader writes (the title's argument passes) first.
        l.ResourceBarrier(&[uav_barrier()]);
        l.SetComputeRootSignature(&c.root);
        l.SetPipelineState(&c.pso);
        l.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
        l.SetComputeRootUnorderedAccessView(1, gpu);
        l.SetComputeRootUnorderedAccessView(2, budget);
        l.SetComputeRootUnorderedAccessView(3, out);
        l.Dispatch(records.div_ceil(64), 1, 1);
        l.ResourceBarrier(&[uav_barrier()]);
    }
    Some(match scaled {
        Some((out, at)) => (out, u64::from(at)),
        // SAFETY: a live buffer.
        None => (buffer.clone(), gpu - unsafe { buffer.GetGPUVirtualAddress() }),
    })
}

/// Runs `max` records of `signature` from `args` (a host copy of title
/// memory) at `offset`, with their count at `counter` if there is one: both
/// read as arguments, after whatever wrote them (the clamp, or the draw's
/// own binding).
pub(crate) fn execute(
    list: &HostList,
    signature: &ID3D12CommandSignature,
    max: u32,
    (args, offset): (&ID3D12Resource, u64),
    counter: Option<(&ID3D12Resource, u64)>,
) {
    list.buffer_state(args, BUFFER_READ);
    if let Some((c, _)) = counter {
        list.buffer_state(c, BUFFER_READ);
    }
    // SAFETY: an open list with everything set; host copies the list keeps
    // alive, a cached signature.
    unsafe {
        list.list.ExecuteIndirect(
            signature,
            max,
            args,
            offset,
            counter.map(|(c, _)| c),
            counter.map_or(0, |(_, at)| at),
        )
    };
}

pub(crate) fn uav_barrier() -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: std::mem::ManuallyDrop::new(None),
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

    /// The clamp compiles with the system's compiler and the host takes it.
    #[test]
    fn argument_clamp_builds() {
        if super::host().is_none() {
            return; // no host GPU here
        }
        assert!(super::clamp().is_some());
    }

    /// `words` as records of `kind` 12 bytes apart after the clamp ran
    /// over them on the host GPU, and the records it found past the API's
    /// limits; none without a host GPU.
    fn clamped(kind: u32, words: &[u32]) -> Option<(Vec<u32>, u32)> {
        let host = super::host()?;
        super::clamp()?;
        let (buffer, data): (ID3D12Resource, *mut u8) =
            host.shared_buffer((words.len() * 4) as u64)?;
        // SAFETY: the new buffer's own mapped bytes, as many as `words`.
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), data.cast::<u32>(), words.len()) };
        let list = host.new_list().ok()?;
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        let records = words.len() as u32 / 3;
        assert!(super::bound(&list, &buffer, gpu, (kind, 12, records)));
        list.close();
        host.execute(&[&list]);
        // SAFETY: as above; the list's run finished.
        let out = unsafe { std::slice::from_raw_parts(data.cast::<u32>(), words.len()) }.to_vec();
        Some((out, list.budget_word(1)?))
    }

    /// Dispatch records of a shader that runs four host groups for each of
    /// the console's: the records to execute have x multiplied (empty past
    /// the API's limit, which is counted), and the title's own keep the
    /// console's counts. A second set of records in the same list goes
    /// after the first.
    #[test]
    fn dispatch_records_are_scaled_in_a_copy() {
        let Some(host) = super::host() else {
            eprintln!("no host GPU; skipped");
            return;
        };
        if super::clamp().is_none() {
            return;
        }
        let garbage = [0xDEAD_BEEF, 1, 1];
        let words = [[5, 1, 1], [30_000, 2, 1], [16_383, 3, 2], garbage].concat();
        let (buffer, data): (ID3D12Resource, *mut u8) =
            host.shared_buffer((words.len() * 4) as u64).unwrap();
        // SAFETY: the new buffer's own mapped bytes, as many as `words`.
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), data.cast::<u32>(), words.len()) };
        let list = host.new_list().unwrap();
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        let (out, at) = super::bound_scaled(&list, &buffer, gpu, (2, 12, 4), 4).unwrap();
        let (again, after) = super::bound_scaled(&list, &buffer, gpu, (2, 12, 1), 2).unwrap();
        assert_eq!((at, after), (0, 48));
        assert_eq!(out, again);
        // Other kinds have no scaled form.
        assert!(super::bound_scaled(&list, &buffer, gpu, (0, 12, 1), 4).is_none());
        list.close();
        host.execute(&[&list]);
        let mut scaled = std::ptr::null_mut();
        // SAFETY: a mappable buffer of 64 KiB; the list's run finished.
        let got = unsafe {
            out.Map(0, None, Some(&mut scaled)).unwrap();
            std::slice::from_raw_parts(scaled.cast::<u32>(), 15).to_vec()
        };
        let want = [
            [20, 1, 1],
            [0, 0, 0],
            [65_532, 3, 2],
            [0, 0, 0],
            // The second set: the first record again, two waves.
            [10, 1, 1],
        ]
        .concat();
        assert_eq!(got, want);
        // SAFETY: as above.
        let title = unsafe { std::slice::from_raw_parts(data.cast::<u32>(), words.len()) };
        assert_eq!(title, [[5, 1, 1], [30_000, 2, 1], [16_383, 3, 2], [0, 0, 0]].concat());
        // Counted: the 120,000 host groups and the garbage record.
        assert_eq!(list.budget_word(1), Some(2));
    }

    #[test]
    fn mesh_dispatches_past_the_limit_run_empty_rather_than_clamped() {
        let garbage = [0xDEAD_BEEF, 0x1234_5678, 0x9ABC_DEF0];
        let words = [
            [5, 1, 1],
            [65_535, 1, 1],
            [65_536, 1, 1],
            garbage,
            // y and z are at most 1 whatever they hold, as before.
            [100, 3, 0],
        ]
        .concat();
        let Some((out, rejected)) = clamped(10, &words) else {
            eprintln!("no host GPU; skipped");
            return;
        };
        let want = [
            [5, 1, 1],
            [65_535, 1, 1],
            [0, 1, 1],
            [0, 1, 1],
            [100, 1, 0],
        ]
        .concat();
        assert_eq!(out, want);
        assert_eq!(rejected, 2);
    }

    #[test]
    fn dispatches_past_the_limit_run_empty_rather_than_clamped() {
        let words = [
            [2, 3, 4],
            [70_000, 1, 1],
            [1, 1, 70_000],
            // Within the dimension limit but past 2^20 groups: empty, as
            // before, and not counted.
            [65_535, 65_535, 1],
        ]
        .concat();
        let Some((out, rejected)) = clamped(2, &words) else {
            eprintln!("no host GPU; skipped");
            return;
        };
        let want = [[2, 3, 4], [0, 0, 0], [0, 0, 0], [0, 0, 0]].concat();
        assert_eq!(out, want);
        assert_eq!(rejected, 2);
    }
}
