//! What our own passes over the copies in the card's memory cost on the
//! card, timed alone on the host adapter, with no title (ignored by
//! default; `cargo test -p victory-gpu --release --lib card_bench --
//! --ignored --nocapture`). A run of the title splits the card's busy time
//! per submission (`crate::submits`: copies up and their rehash, the
//! title's lists, the compare after them); these say what each part of
//! ours costs and what a change to it buys, without a run.
//!
//! The shapes are the opening's (speed-card-r4-cnt, 5k shots, a frame):
//! some 500 ranges sent up to the card's copies (130-240 MB), each copy's
//! pieces hashed again after its ranges, and some 17,000 pieces compared
//! after the lists in a few hundred passes.

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::host::{host, transition};

/// The compare as it was before it hashed a piece with a group: one thread
/// walks a piece's 4,096 16-byte blocks alone.
const ONE_THREAD: &str = r#"
#define RS "RootConstants(num32BitConstants=6, b0), SRV(t0), UAV(u0), UAV(u1)"
cbuffer Span : register(b0) {
    uint first; uint skew; uint size; uint pieces; uint out_at; uint compare;
};
ByteAddressBuffer now : register(t0);
RWByteAddressBuffer hashes : register(u0);
RWByteAddressBuffer differs : register(u1);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= pieces) return;
    uint piece = first + id.x;
    uint lo = piece * 65536u;
    lo = lo > skew ? lo - skew : 0u;
    uint hi = min((piece + 1u) * 65536u - skew, size);
    lo = lo & ~15u;
    hi = (hi + 15u) & ~15u;
    uint4 h = uint4(0x9E3779B9u, 0x85EBCA6Bu, 0xC2B2AE35u, 0x27D4EB2Fu);
    [loop]
    for (uint at = lo; at < hi; at += 16u) {
        h = (h ^ now.Load4(at)) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
    }
    if (compare != 0u) {
        differs.Store(out_at + id.x * 4u, any(h != hashes.Load4(piece * 16u)) ? 1u : 0u);
    } else {
        hashes.Store4(piece * 16u, h);
    }
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

fn compile(device: &ID3D12Device, source: &str) -> Pass {
    let mut code: Option<ID3DBlob> = None;
    // SAFETY: the source and names outlive the call; the blob's own bytes.
    unsafe {
        D3DCompile(source.as_ptr().cast(), source.len(), s!("bench"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None)
            .expect("the pass compiles");
        let code = code.expect("compiled code");
        let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).expect("root signature");
        let pso = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                ..Default::default()
            })
            .expect("pipeline");
        Pass { root, pso }
    }
}

/// Milliseconds a list recorded by `record` takes, run and waited for,
/// the best of five (the first run warms the pipeline up).
fn timed(record: impl Fn(&crate::host::HostList)) -> f64 {
    let host = host().expect("a host adapter");
    let list = host.new_list().expect("a host list");
    let mut best = f64::MAX;
    for _ in 0..6 {
        record(&list);
        list.close();
        let started = std::time::Instant::now();
        host.execute(&[&list]);
        best = best.min(started.elapsed().as_secs_f64() * 1e3);
        list.reset();
    }
    best
}

/// The rehash and the compare, one thread a piece against a group a
/// piece: one pass over 1,024 pieces (64 MiB), and 500 passes of 2 pieces
/// (as after 500 ranges sent up, each a pass of its own).
#[test]
#[ignore = "a measurement on the host adapter: run with --ignored --nocapture"]
fn card_bench_hash_passes() {
    let Some(host) = host() else {
        return;
    };
    const PIECES: u32 = 1024;
    let size = u64::from(PIECES) << 16;
    let (Some(now), Some(hashes), Some(differs)) =
        (host.uav_buffer(size), host.uav_buffer(16 * u64::from(PIECES)), host.uav_buffer(4 * u64::from(PIECES)))
    else {
        return;
    };
    let one = compile(&host.device, ONE_THREAD);
    let group = compile(&host.device, crate::host::CARD_COMPARE);
    // SAFETY: live buffers.
    let (now, hashes, differs) =
        unsafe { (now.GetGPUVirtualAddress(), hashes.GetGPUVirtualAddress(), differs.GetGPUVirtualAddress()) };
    for (name, pass, by_group) in [("one thread a piece", &one, false), ("a group a piece", &group, true)] {
        for (passes, pieces) in [(1u32, PIECES), (500, 2)] {
            let ms = timed(|list| {
                // SAFETY: an open list; the pass's own root signature and
                // pipeline; live buffers that hold every piece named.
                unsafe {
                    list.list.SetComputeRootSignature(&pass.root);
                    list.list.SetPipelineState(&pass.pso);
                    list.list.SetComputeRootShaderResourceView(1, now);
                    list.list.SetComputeRootUnorderedAccessView(2, hashes);
                    list.list.SetComputeRootUnorderedAccessView(3, differs);
                    for k in 0..passes {
                        let constants = [(k * pieces) % PIECES, 0, size as u32, pieces, 0, 1];
                        if by_group {
                            crate::host::card_compare_dispatch(&list.list, constants);
                        } else {
                            list.list.SetComputeRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
                            list.list.Dispatch(pieces.div_ceil(64), 1, 1);
                        }
                    }
                }
            });
            println!("hash, {name}: {passes} passes of {pieces} pieces: {ms:.2} ms");
        }
    }
}

/// Copies up to a buffer in the card's memory from one in the PC's: 500
/// ranges of 256 KiB (125 MB, about a frame's), with a barrier to a shader
/// read after each copy's ranges, as `Host::card_before` recorded them,
/// against one barrier after all of them.
#[test]
#[ignore = "a measurement on the host adapter: run with --ignored --nocapture"]
fn card_bench_copies_up() {
    let Some(host) = host() else {
        return;
    };
    const RANGES: u64 = 500;
    const RANGE: u64 = 256 << 10;
    // Ten copies of 50 ranges each, as ten title buffers.
    const COPIES: u64 = 10;
    let size = RANGES / COPIES * RANGE;
    let mut cards = Vec::new();
    let mut stagings = Vec::new();
    for _ in 0..COPIES {
        let (Some(card), Some((staging, _))) = (host.uav_buffer(size), host.shared_buffer(size)) else {
            return;
        };
        cards.push(card);
        stagings.push(staging);
    }
    let copy = D3D12_RESOURCE_STATE_COPY_DEST;
    let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    for each in [true, false] {
        let ms = timed(|list| {
            let mut moved = Vec::new();
            // SAFETY: an open list; live buffers; the ranges lie in them;
            // each card buffer is common, promoted to a copy destination,
            // and moved to a shader read once.
            unsafe {
                for (card, staging) in cards.iter().zip(&stagings) {
                    for r in 0..RANGES / COPIES {
                        list.list.CopyBufferRegion(card, r * RANGE, staging, r * RANGE, RANGE);
                    }
                    if each {
                        list.list.ResourceBarrier(&[transition(card, copy, read)]);
                    } else {
                        moved.push(transition(card, copy, read));
                    }
                }
                if !each {
                    list.list.ResourceBarrier(&moved);
                }
            }
        });
        let how = if each { "a barrier after each copy's ranges" } else { "one barrier after all" };
        println!("copies up, {RANGES} ranges of {} KiB, {how}: {ms:.2} ms", RANGE >> 10);
    }
}

/// Every thread reads a table at an index of its own, as translated shaders
/// read the tables by view heap slot (`descriptor::host`: strides, kinds,
/// addresses), eight reads each, the indices spread over the whole table.
const SPREAD: &str = r#"
#define RS "RootConstants(num32BitConstants=1, b0), SRV(t0), UAV(u0)"
cbuffer Size : register(b0) { uint entries; };
ByteAddressBuffer table : register(t0);
RWByteAddressBuffer sums : register(u0);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = id.x * 2654435761u + 12345u;
    uint sum = 0;
    [unroll]
    for (uint k = 0; k < 8; k++) {
        x = x * 1664525u + 1013904223u;
        sum += table.Load((x % entries) * 4u);
    }
    if (sum == 0x7fffffffu) sums.Store(0, sum);
}
"#;

/// A buffer of `size` bytes in a heap of `heap` (properties), common.
fn buffer_in(heap: &D3D12_HEAP_PROPERTIES, size: u64, state: D3D12_RESOURCE_STATES) -> Option<ID3D12Resource> {
    let host = host()?;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: plain buffer creation.
    unsafe { host.device.CreateCommittedResource(heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut buffer) }.ok()?;
    buffer
}

/// Tables read divergently by every thread (1M threads, 8 reads each) from
/// the upload heap (where the tables by view heap slot are), from memory
/// the CPU maps write-back (where small title buffers' copies are), from
/// the card's own memory, and from the card's memory the CPU writes
/// (`D3D12_HEAP_TYPE_GPU_UPLOAD`, resizable BAR) where the device has it.
#[test]
#[ignore = "a measurement on the host adapter: run with --ignored --nocapture"]
fn card_bench_tables() {
    let Some(host) = host() else {
        return;
    };
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
    // SAFETY: the struct the feature names, of its size.
    let gpu_upload = unsafe {
        host.device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS16,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS16>() as u32,
        )
    }
    .is_ok()
        && options.GPUUploadHeapSupported.as_bool();
    println!("GPU upload heap (resizable BAR): {gpu_upload}");
    let spread = compile(&host.device, SPREAD);
    let Some(sums) = host.uav_buffer(256) else {
        return;
    };
    // SAFETY: a live buffer.
    let sums = unsafe { sums.GetGPUVirtualAddress() };
    let upload = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
    let card = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let card_cpu = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() };
    let mapped = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_CUSTOM,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
        MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
        ..Default::default()
    };
    for entries in [1u32 << 16, 1 << 20] {
        let size = u64::from(entries) * 4;
        let mut kinds = vec![
            ("upload heap", buffer_in(&upload, size, D3D12_RESOURCE_STATE_GENERIC_READ)),
            ("mapped write-back", buffer_in(&mapped, size, D3D12_RESOURCE_STATE_COMMON)),
            ("the card's memory", buffer_in(&card, size, D3D12_RESOURCE_STATE_COMMON)),
        ];
        if gpu_upload {
            kinds.push(("the card's memory the CPU writes", buffer_in(&card_cpu, size, D3D12_RESOURCE_STATE_GENERIC_READ)));
        }
        for (name, table) in kinds {
            let Some(table) = table else {
                println!("{name}: no buffer");
                continue;
            };
            // SAFETY: a live buffer.
            let at = unsafe { table.GetGPUVirtualAddress() };
            let ms = timed(|list| {
                // SAFETY: an open list; the pass's own root signature and
                // pipeline; live buffers; every index lies in the table.
                unsafe {
                    list.list.SetComputeRootSignature(&spread.root);
                    list.list.SetPipelineState(&spread.pso);
                    list.list.SetComputeRoot32BitConstants(0, 1, (&raw const entries).cast(), 0);
                    list.list.SetComputeRootShaderResourceView(1, at);
                    list.list.SetComputeRootUnorderedAccessView(2, sums);
                    list.list.Dispatch((1 << 20) / 64, 1, 1);
                }
            });
            println!("table of {} KiB, 1M threads x 8 reads, {name}: {ms:.2} ms", size >> 10);
        }
    }
}

/// A one-group pass that counts its runs (the work of a tiny dispatch).
const COUNT: &str = r#"
#define RS "UAV(u0)"
RWByteAddressBuffer hits : register(u0);
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void main() {
    uint was;
    hits.InterlockedAdd(0, 1, was);
}
"#;

/// What an indirect dispatch's clamp costs the card (`crate::indirect`):
/// 2,000 one-group dispatches (some 950 indirect dispatches and 1,200 mesh
/// draws with scattered records are clamped one by one in an opening
/// frame), direct, against indirect with a clamp each, as `crate::draw`
/// records them: the clamp's waits and state changes, its pass, then the
/// execution.
#[test]
#[ignore = "a measurement on the host adapter: run with --ignored --nocapture"]
fn card_bench_clamps() {
    let Some(host) = host() else {
        return;
    };
    const RUNS: u32 = 2000;
    let (Some(hits), Some((record, ptr))) = (host.uav_buffer(256), host.shared_buffer(64)) else {
        return;
    };
    // SAFETY: the mapping holds 64 bytes; nothing runs yet.
    unsafe { std::ptr::copy_nonoverlapping([1u32, 1, 1].as_ptr().cast::<u8>(), ptr, 12) };
    let count = compile(&host.device, COUNT);
    let arg = D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default() };
    let desc = D3D12_COMMAND_SIGNATURE_DESC { ByteStride: 12, NumArgumentDescs: 1, pArgumentDescs: &arg, NodeMask: 0 };
    let mut signature: Option<ID3D12CommandSignature> = None;
    // SAFETY: a valid single-argument command signature description.
    unsafe { host.device.CreateCommandSignature(&desc, None::<&ID3D12RootSignature>, &mut signature) }
        .expect("a command signature");
    let signature = signature.expect("a command signature");
    // SAFETY: a live buffer.
    let hits = unsafe { hits.GetGPUVirtualAddress() };
    for indirect in [false, true] {
        let ms = timed(|list| {
            for _ in 0..RUNS {
                let scratch = if indirect {
                    let Some(scratch) = crate::indirect::bound(list, (&record, 0), None, (2, 12, 1)) else {
                        return;
                    };
                    Some(scratch)
                } else {
                    None
                };
                // SAFETY: an open list; the pass's own root signature and
                // pipeline; live buffers; the scratch buffer holds the
                // clamped record.
                unsafe {
                    list.list.SetComputeRootSignature(&count.root);
                    list.list.SetPipelineState(&count.pso);
                    list.list.SetComputeRootUnorderedAccessView(0, hits);
                    match &scratch {
                        Some(scratch) => list.list.ExecuteIndirect(&signature, 1, scratch, 0, None, 0),
                        None => list.list.Dispatch(1, 1, 1),
                    }
                }
            }
        });
        let how = if indirect { "indirect, a clamp each" } else { "direct" };
        println!("{RUNS} one-group dispatches, {how}: {ms:.2} ms");
    }
}
