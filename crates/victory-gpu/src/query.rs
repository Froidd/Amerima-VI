//! Query heaps, and occlusion queries measured on the host GPU.
//!
//! By default no query runs on the host: a heap only remembers its
//! description, and `ResolveQueryData` (`crate::list`) writes plausible
//! values: every occlusion query "a million samples passed", every binary
//! one "visible". The title's world frames begin and end some 28 occlusion
//! queries in one list, each around a 36-index draw with the depth test on
//! and depth writes off (bounding boxes drawn against the depth buffer, as
//! occlusion culling does: capture of run water-peek-2, frame 1456), and
//! resolve them all into a buffer of title memory in a later list. With the
//! fixed answer nothing they test is ever found hidden.
//!
//! With `VICTORY_OCCLUSION=1` (off by default until a run measures it) an
//! occlusion heap gets a host occlusion heap of the same count; a list's
//! `BeginQuery`/`EndQuery` of an occlusion or binary occlusion query record
//! the host's own around the same draws, and `ResolveQueryData` resolves
//! them on the host into a read-back buffer, whose values go into the
//! title's buffer when the list has run (`HostList::defer_read_back`, before
//! the list's bottom-of-pipe writes, so a fence the title waits on comes
//! after them). The idea and its shape are upstream VIctory pull requests
//! #1731 (fiestorra) and #159 (r4tedx), neither measured in a title.
//!
//! What a result can be that the console's is not, and what it does then:
//!
//! - **Late.** The host writes the values into title memory when the list
//!   has run, where the console's GPU writes them as the resolve runs. A
//!   reader on the GPU later in the same submission (none seen: there is no
//!   predication here at all) would read the previous results; a reader on
//!   the CPU after the title's fence reads these. Late results show as an
//!   object appearing or disappearing a frame after it should.
//! - **Too small.** A query whose draws we did not make (dropped: a host
//!   pipeline not made yet, a draw refused) counts fewer samples than the
//!   console: such a query (one whose list dropped a draw on its recording
//!   thread between its begin and end) resolves as "visible" instead, as
//!   before. A query begun in one list and ended in another, or resolved
//!   before it ended, is not measured either (D3D12 cannot), and resolves as
//!   before.
//! - **Different counts.** Sample counts depend on the host's rasterisation
//!   and multisampling; titles compare them with thresholds or zero.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::Mutex;

use crate::object::{self, E_INVALIDARG, HRESULT, Iid, Object, QUERY_HEAP, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

const HEAP_IIDS: [Iid; 4] = [
    guid(
        0x0d9658ae,
        0xed45,
        0x469e,
        [0xa6, 0x1d, 0x97, 0x0e, 0xc5, 0x83, 0xca, 0xb4],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

/// Query heap types and query types, as D3D12 numbers them (the console's
/// are the same).
const HEAP_OCCLUSION: u32 = 0;
pub(crate) const OCCLUSION: u32 = 0;
pub(crate) const BINARY: u32 = 1;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Desc {
    kind: u32,
    count: u32,
    nodes: u32,
}

/// Where a query of a measured heap stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    /// Never begun, or begun and never ended where it was begun.
    Idle,
    /// Begun in host list `list` (its address) as `kind`, with that list's
    /// recording thread's dropped-draw count then.
    Open { list: usize, kind: u32, dropped: u64 },
    /// Ended as `kind`; `whole` if no draw was dropped while it was open.
    Ended { kind: u32, whole: bool },
}

#[repr(C)]
struct Heap {
    object: Object,
    desc: Desc,
    /// The host's heap, with `VICTORY_OCCLUSION=1` for an occlusion heap.
    #[cfg(windows)]
    host: Option<windows::Win32::Graphics::Direct3D12::ID3D12QueryHeap>,
    marks: Marks,
}

/// Where each query of a heap stands.
type Marks = std::sync::Arc<Mutex<Vec<Mark>>>;

/// Whether occlusion queries are measured on the host: `VICTORY_OCCLUSION=1`.
pub(crate) fn measured() -> bool {
    #[cfg(test)]
    if TEST_MEASURED.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_OCCLUSION").is_some_and(|v| v == "1"))
}

#[cfg(windows)]
fn host_heap(desc: &Desc) -> Option<windows::Win32::Graphics::Direct3D12::ID3D12QueryHeap> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_QUERY_HEAP_DESC, D3D12_QUERY_HEAP_TYPE_OCCLUSION};
    if desc.kind != HEAP_OCCLUSION || desc.count == 0 || !measured() {
        return None;
    }
    let host = crate::host::host()?;
    let mut heap = None;
    // SAFETY: a plain creation with a description of ours.
    let made = unsafe {
        host.device.CreateQueryHeap(
            &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_OCCLUSION, Count: desc.count, NodeMask: 0 },
            &mut heap,
        )
    };
    if let Err(e) = made {
        tracing::warn!(error = %e, count = desc.count, "no host occlusion query heap: its queries answer as before");
    }
    heap
}

/// Device method.
pub(crate) extern "system" fn create(
    _: This,
    desc: *const Desc,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    #[cfg(windows)]
    let host = host_heap(&desc);
    #[cfg(windows)]
    tracing::debug!(?desc, measured = host.is_some(), "query heap");
    #[cfg(not(windows))]
    tracing::debug!(?desc, "query heap");
    let heap = Box::new(Heap {
        object: Object::new(&FUNCTIONS),
        desc,
        #[cfg(windows)]
        host,
        marks: std::sync::Arc::new(Mutex::new(vec![Mark::Idle; desc.count as usize])),
    });
    object::hand_out(QUERY_HEAP, heap, iid, &HEAP_IIDS, out)
}

/// Tests: heaps made from now on measure as with `VICTORY_OCCLUSION=1`.
#[cfg(test)]
pub(crate) static TEST_MEASURED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tests: a query heap of `kind` and `count` made through the device method.
#[cfg(test)]
pub(crate) fn heap_for_test(kind: u32, count: u32) -> This {
    let desc = Desc { kind, count, nodes: 0 };
    let mut out = std::ptr::null();
    assert_eq!(create(std::ptr::null(), &desc, &HEAP_IIDS[0], &mut out), crate::object::S_OK);
    out
}

/// `this` as one of our query heaps.
fn heap<'a>(this: This) -> Option<&'a Heap> {
    if this.is_null() {
        return None;
    }
    // SAFETY: the title passes one of our objects; its first word is its
    // function table, which tells a query heap.
    let table = unsafe { *this.cast::<*const *const ()>() };
    // SAFETY: an object with our table is a boxed `Heap`, alive while the
    // title uses it.
    (table == FUNCTIONS.0.as_ptr()).then(|| unsafe { &*this.cast::<Heap>() })
}

/// For a begin or end of query `index` of `kind` in heap `this` in host
/// list `list` (its address), whose recording thread has dropped `dropped`
/// draws so far: the host heap to record it on, if it is to be recorded.
/// A begin always is (a query may be begun again, in another list); an end
/// only in the list that began it as the same kind.
#[cfg(windows)]
pub(crate) fn mark(
    this: This,
    kind: u32,
    index: u32,
    list: usize,
    dropped: u64,
    begin: bool,
) -> Option<windows::Win32::Graphics::Direct3D12::ID3D12QueryHeap> {
    if !matches!(kind, OCCLUSION | BINARY) {
        return None;
    }
    let heap = heap(this)?;
    let host = heap.host.clone()?;
    let mut marks = heap.marks.lock().unwrap_or_else(|e| e.into_inner());
    let at = marks.get_mut(index as usize)?;
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if begin {
        if let Mark::Open { list: l, .. } = *at
            && l == list
        {
            // Begun again where it is open: D3D12 refuses that.
            return None;
        }
        *at = Mark::Open { list, kind, dropped };
        open.push((list, heap.marks.clone(), kind, index, host.clone()));
        return Some(host);
    }
    match *at {
        Mark::Open { list: l, kind: k, dropped: d } if l == list && k == kind => {
            *at = Mark::Ended { kind, whole: d == dropped };
            open.retain(|o| !(o.0 == list && std::sync::Arc::ptr_eq(&o.1, &heap.marks) && o.3 == index));
            Some(host)
        }
        _ => None,
    }
}

/// Host queries begun and not yet ended: the host list (its address), the
/// title heap's marks (which outlive the heap while a list holds them), the
/// kind, the index and the host heap.
#[cfg(windows)]
type Opened = (usize, Marks, u32, u32, windows::Win32::Graphics::Direct3D12::ID3D12QueryHeap);
#[cfg(windows)]
static OPEN: Mutex<Vec<Opened>> = Mutex::new(Vec::new());

/// Host list `list` closes: a host query it began and did not end is ended
/// there (D3D12 refuses to close a list with one open) and left unmeasured:
/// a resolve of it answers as without the switch.
#[cfg(windows)]
pub(crate) fn close_open(list: &crate::host::HostList) {
    use windows::Win32::Graphics::Direct3D12::D3D12_QUERY_TYPE;
    let at = std::ptr::from_ref(list) as usize;
    let ended: Vec<Opened> = {
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        if open.is_empty() {
            return;
        }
        let (mine, rest) = std::mem::take(&mut *open).into_iter().partition(|o| o.0 == at);
        *open = rest;
        mine
    };
    for (_, marks, kind, index, host) in ended {
        // SAFETY: an open list that began this query on this host heap.
        unsafe { list.list.EndQuery(&host, D3D12_QUERY_TYPE(kind as i32), index) };
        let mut marks = marks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = marks.get_mut(index as usize)
            && matches!(*m, Mark::Open { list: l, .. } if l == at)
        {
            *m = Mark::Idle;
        }
    }
}

/// For a resolve of queries `first..first + count` of `kind` in heap
/// `this`: the host heap to resolve them from, if every one of them ended
/// as that kind, and which of them are whole (no draw of theirs dropped).
#[cfg(windows)]
pub(crate) fn resolvable(
    this: This,
    kind: u32,
    first: u32,
    count: u32,
) -> Option<(windows::Win32::Graphics::Direct3D12::ID3D12QueryHeap, Vec<bool>)> {
    if !matches!(kind, OCCLUSION | BINARY) || count == 0 {
        return None;
    }
    let heap = heap(this)?;
    let host = heap.host.clone()?;
    let marks = heap.marks.lock().unwrap_or_else(|e| e.into_inner());
    let end = first.checked_add(count)? as usize;
    let whole = marks
        .get(first as usize..end)?
        .iter()
        .map(|m| match *m {
            Mark::Ended { kind: k, whole } if k == kind => Some(whole),
            _ => None,
        })
        .collect::<Option<Vec<bool>>>()?;
    Some((host, whole))
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(
        QUERY_HEAP,
        iid,
        object::is(iid, &HEAP_IIDS).then_some(this),
        out,
    )
}
extern "system" fn release(this: This) -> u32 {
    object::release_boxed::<Heap>(this)
}

/// IUnknown 3, object 4, device child 1.
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<QUERY_HEAP, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    Table(f)
};
