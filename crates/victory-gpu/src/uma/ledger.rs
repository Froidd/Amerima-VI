//! What our memory is for and where it lies: every heap and committed
//! resource the host makes through the helpers in `crate::host` (and the
//! texture blocks of `crate::pool`) is counted here by purpose and by place
//! (the card's own memory, or the PC's), and uncounted again when the last
//! reference to the D3D12 object goes.
//!
//! Why: on the RTX 4060 the process ran 700 MB past the card's budget
//! (7,642 MB in use of 6,924, 2026-11-27 probe run) with every room rule
//! of ours saying no, and nothing said who held the memory. DXGI only gives
//! the process's total; this gives ours by purpose, and the difference is
//! what the driver, the swap chain and untracked objects hold.
//!
//! How the "uncounted again" works: the object is given a COM object of ours
//! as private data (`SetPrivateDataInterface`); D3D12 releases it when the
//! object is destroyed, and its last release subtracts the bytes. The same
//! mechanism `crate::pool` uses to give texture pieces back.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::ID3D12Object;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// What a piece of memory is for. The order is the report's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Purpose {
    /// A title buffer's host copy: the CPU's side, or the one buffer shaders
    /// read where the copy has one side (`crate::shadow`).
    TitleBuffer,
    /// The card side of a title buffer's copy.
    TitleBufferCard,
    /// A window of title memory outside buffers (its CPU side, or its one side).
    Window,
    /// A window's card side.
    WindowCard,
    /// Hashes and "before" twins of card copies, and their compare results.
    CardCompare,
    /// Title memory by address (ray-tracing arenas, `crate::memory`).
    Arena,
    /// Textures the title fills: blocks of `crate::pool` and textures of their own.
    Texture,
    /// Render targets, depth and unordered-access textures.
    Target,
    /// Staging memory of texture uploads.
    TextureStaging,
    /// A list's upload buffers: sources and destinations of copies the list records.
    ListUpload,
    /// A list's scratch memory (may be named by descriptor slots).
    ListScratch,
    /// Memory what shaders wrote is fetched into.
    Fetch,
    /// What a submission sends up of its own (`crate::host::send`).
    SendUp,
    /// Descriptor heaps' side buffers.
    Descriptor,
    /// Everything not sorted yet.
    Other,
}

pub(crate) const PURPOSES: usize = 15;

impl Purpose {
    pub(crate) const ALL: [Purpose; PURPOSES] = [
        Purpose::TitleBuffer,
        Purpose::TitleBufferCard,
        Purpose::Window,
        Purpose::WindowCard,
        Purpose::CardCompare,
        Purpose::Arena,
        Purpose::Texture,
        Purpose::Target,
        Purpose::TextureStaging,
        Purpose::ListUpload,
        Purpose::ListScratch,
        Purpose::Fetch,
        Purpose::SendUp,
        Purpose::Descriptor,
        Purpose::Other,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Purpose::TitleBuffer => "title buffers",
            Purpose::TitleBufferCard => "title buffers' card sides",
            Purpose::Window => "windows",
            Purpose::WindowCard => "windows' card sides",
            Purpose::CardCompare => "card compares",
            Purpose::Arena => "arenas",
            Purpose::Texture => "textures",
            Purpose::Target => "targets",
            Purpose::TextureStaging => "texture staging",
            Purpose::ListUpload => "list uploads",
            Purpose::ListScratch => "list scratch",
            Purpose::Fetch => "fetches",
            Purpose::SendUp => "sent up",
            Purpose::Descriptor => "descriptors",
            Purpose::Other => "other",
        }
    }

    /// Memory that only command lists recorded after it was made can name:
    /// copy sources and destinations of the lists that asked for it, never a
    /// descriptor slot that lists already in the air read by index. Such
    /// memory needs no wait for residency before use (`crate::host::resident`
    /// and `crate::host::mapped` exist for the others: lists sent before the
    /// memory was mapped read our descriptor heaps as they are, and the
    /// device was lost when a slot showed memory not mapped yet). The system
    /// makes a list sent after the memory's creation wait for its mapping.
    pub(crate) fn private(self) -> bool {
        matches!(self, Purpose::ListUpload | Purpose::ListScratch | Purpose::TextureStaging | Purpose::Fetch | Purpose::SendUp)
    }
}

/// Where memory lies.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Place {
    /// The card's own memory (L1 on a discrete card).
    Card,
    /// The PC's memory (L0), whether the CPU maps it or not.
    Pc,
}

/// Live bytes and objects by place and purpose.
static BYTES: [[AtomicU64; PURPOSES]; 2] = [const { [const { AtomicU64::new(0) }; PURPOSES] }; 2];
static OBJECTS: [[AtomicU64; PURPOSES]; 2] = [const { [const { AtomicU64::new(0) }; PURPOSES] }; 2];
/// Objects that could not be given the private data (never uncounted, so
/// never counted).
static UNTRACKED: AtomicU64 = AtomicU64::new(0);

/// Counts `bytes` of `object` (a heap or a resource) as `purpose` in `place`
/// until the object is destroyed.
pub(crate) fn track(object: &impl Interface, purpose: Purpose, place: Place, bytes: u64) {
    const KEY: GUID = GUID::from_u128(0x3c1b7a52_9d0e_4f6a_b8e1_5a2f6c7d9e04);
    let Ok(object) = object.cast::<ID3D12Object>() else {
        UNTRACKED.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let entry = Box::into_raw(Box::new(Entry {
        methods: &METHODS.0,
        references: AtomicU32::new(1),
        purpose,
        place,
        bytes,
    }));
    // Counted before the object can release it.
    BYTES[place as usize][purpose as usize].fetch_add(bytes, Ordering::Relaxed);
    OBJECTS[place as usize][purpose as usize].fetch_add(1, Ordering::Relaxed);
    // SAFETY: a COM object of ours with one reference, which `held` takes
    // and drops at the end of this block; the D3D12 object takes its own.
    unsafe {
        let held = IUnknown::from_raw(entry.cast());
        if object.SetPrivateDataInterface(&KEY, &held).is_err() {
            // Not given to the object: uncounted now, by our own release
            // (the last reference) when `held` drops.
            UNTRACKED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Live bytes and objects: `[place][purpose]`.
pub(crate) fn totals() -> ([[u64; PURPOSES]; 2], [[u64; PURPOSES]; 2]) {
    let read = |a: &[[AtomicU64; PURPOSES]; 2]| {
        let mut out = [[0u64; PURPOSES]; 2];
        for (p, row) in a.iter().enumerate() {
            for (k, v) in row.iter().enumerate() {
                out[p][k] = v.load(Ordering::Relaxed);
            }
        }
        out
    };
    (read(&BYTES), read(&OBJECTS))
}

/// Our live bytes in `place`, all purposes.
pub(crate) fn bytes_in(place: Place) -> u64 {
    BYTES[place as usize].iter().map(|b| b.load(Ordering::Relaxed)).sum()
}

pub(crate) fn untracked() -> u64 {
    UNTRACKED.load(Ordering::Relaxed)
}

/// The private data object: uncounts its bytes on its last release.
#[repr(C)]
struct Entry {
    methods: &'static [*const (); 3],
    references: AtomicU32,
    purpose: Purpose,
    place: Place,
    bytes: u64,
}

struct Methods([*const (); 3]);
// SAFETY: function addresses only.
unsafe impl Sync for Methods {}

static METHODS: Methods = Methods([query as *const (), add_ref as *const (), release as *const ()]);

unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    const E_NOINTERFACE: HRESULT = HRESULT(0x8000_4002_u32 as i32);
    // SAFETY: COM's arguments.
    unsafe {
        if out.is_null() {
            return HRESULT(0x8000_4003_u32 as i32);
        }
        if iid.as_ref().is_some_and(|iid| *iid == IUnknown::IID) {
            add_ref(this);
            *out = this;
            return HRESULT(0);
        }
        *out = std::ptr::null_mut();
    }
    E_NOINTERFACE
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    // SAFETY: one of ours, alive while a reference to it is.
    unsafe { (*this.cast::<Entry>()).references.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    // SAFETY: as above; the last reference frees the box it was made as.
    unsafe {
        let left = (*this.cast::<Entry>()).references.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            let gone = Box::from_raw(this.cast::<Entry>());
            BYTES[gone.place as usize][gone.purpose as usize].fetch_sub(gone.bytes, Ordering::Relaxed);
            OBJECTS[gone.place as usize][gone.purpose as usize].fetch_sub(1, Ordering::Relaxed);
        }
        left
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_purpose_is_listed_once_in_order() {
        for (i, p) in Purpose::ALL.iter().enumerate() {
            assert_eq!(*p as usize, i, "{p:?}");
        }
    }

    #[test]
    fn only_copy_memory_is_private() {
        // Anything a descriptor slot may show must wait for residency.
        for p in [Purpose::TitleBuffer, Purpose::TitleBufferCard, Purpose::Window, Purpose::Texture, Purpose::Target, Purpose::ListScratch, Purpose::Descriptor, Purpose::Other] {
            assert!(!p.private(), "{p:?}");
        }
    }
}
