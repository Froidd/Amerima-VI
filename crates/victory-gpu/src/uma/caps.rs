//! What this PC's card, driver and system offer the memory manager, asked
//! once when the host device is made and logged as one line.
//!
//! Nothing here is assumed from the vendor or the card's name: an RTX 4060
//! without Resizable BAR and one with it differ only in what the device
//! answers (`GPUUploadHeapSupported`), and that answer is what counts.
//! Resizable BAR itself cannot be asked of D3D12: the line says whether
//! the device offers card memory the CPU maps, which needs it, and nothing
//! more. (On the owner's PC the BIOS has no such setting, 2026-11-27.)

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter1, IDXGIAdapter3};
use windows::core::Interface;

/// The answers.
#[derive(Clone, Debug, Default)]
pub(crate) struct Caps {
    pub(crate) adapter: String,
    pub(crate) vendor: u32,
    pub(crate) device_id: u32,
    /// Bytes the adapter says it has of its own, and of the PC's it may use.
    pub(crate) dedicated: u64,
    pub(crate) shared: u64,
    /// One memory for CPU and GPU (an integrated GPU), and coherent caches.
    pub(crate) uma: bool,
    pub(crate) coherent_uma: bool,
    /// 1: a heap holds buffers or textures only; 2: both.
    pub(crate) heap_tier: i32,
    /// `D3D12_HEAP_TYPE_GPU_UPLOAD` (needs Resizable BAR on a discrete card).
    pub(crate) gpu_upload: bool,
    /// `SetResidencyPriority`, `EnqueueMakeResident` and `OpenExistingHeapFrom*`,
    /// `OpenExistingHeapFromAddress1`.
    pub(crate) device1: bool,
    pub(crate) device3: bool,
    pub(crate) device13: bool,
    /// The PC's physical memory, bytes.
    pub(crate) ram: u64,
}

/// Asks `device` and `adapter` and logs the answers. Called once, when the
/// host device is made.
pub(crate) fn detect(device: &ID3D12Device, adapter: Option<&IDXGIAdapter3>) {
    let mut c = Caps::default();
    // SAFETY: plain queries that fill structures of the given sizes.
    unsafe {
        if let Some(desc) = adapter.and_then(|a| a.cast::<IDXGIAdapter1>().ok()).and_then(|a| a.GetDesc1().ok()) {
            let end = desc.Description.iter().position(|&ch| ch == 0).unwrap_or(desc.Description.len());
            c.adapter = String::from_utf16_lossy(&desc.Description[..end]);
            c.vendor = desc.VendorId;
            c.device_id = desc.DeviceId;
            c.dedicated = desc.DedicatedVideoMemory as u64;
            c.shared = desc.SharedSystemMemory as u64;
        }
        let mut arch = D3D12_FEATURE_DATA_ARCHITECTURE1::default();
        if device
            .CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE1, (&raw mut arch).cast(), size_of_val(&arch) as u32)
            .is_ok()
        {
            c.uma = arch.UMA.as_bool();
            c.coherent_uma = arch.CacheCoherentUMA.as_bool();
        }
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        if device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32)
            .is_ok()
        {
            c.heap_tier = options.ResourceHeapTier.0;
        }
        let mut options16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
        c.gpu_upload = device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16, (&raw mut options16).cast(), size_of_val(&options16) as u32)
            .is_ok()
            && options16.GPUUploadHeapSupported.as_bool();
    }
    c.device1 = device.cast::<ID3D12Device1>().is_ok();
    c.device3 = device.cast::<ID3D12Device3>().is_ok();
    c.device13 = device.cast::<ID3D12Device13>().is_ok();
    c.ram = ram();
    let discrete = !c.uma;
    tracing::info!(
        "uma capabilities: {:?} (vendor {:#06x}, device {:#06x}); {} MB of its own, {} MB of the PC's it may share; {}; heap tier {}; \
         card memory the CPU maps (GPU upload heaps): {}{}; residency priorities {}, queued residency and heaps opened on our memory {}, \
         parts of allocations opened {}; the PC's memory {} MB",
        c.adapter,
        c.vendor,
        c.device_id,
        c.dedicated >> 20,
        c.shared >> 20,
        match (c.uma, c.coherent_uma) {
            (false, _) => "discrete: two memories, the bus between them",
            (true, false) => "one memory (UMA), caches not coherent",
            (true, true) => "one memory (UMA), coherent caches",
        },
        c.heap_tier,
        c.gpu_upload,
        if discrete && !c.gpu_upload { " (on a discrete card: Resizable BAR is off, absent, or not offered to D3D12 by the driver)" } else { "" },
        c.device1,
        c.device3,
        c.device13,
        c.ram >> 20,
    );
}

fn ram() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: the API fills a correctly sized structure.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 { status.ullTotalPhys } else { 0 }
}
