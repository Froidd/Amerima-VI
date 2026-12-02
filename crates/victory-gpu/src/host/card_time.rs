//! Diagnostics: the card's time in our lists for copies in its memory: the
//! one that sends up what changed before a submission (and hashes it), and
//! the compare after the submission's lists. Each stamps the card's clock
//! at its start and its end; the stamps are read when the list comes back
//! (`Host::card_done`). Every five seconds or so, the copies compared most
//! and those whose pieces the compare flagged most.
//!
//! Run ctime4 (walking, RTX 4060, 89 ms frames): 4-5 ms sending, 0.2 ms
//! hashing, 5.4 ms comparing a frame; 11,000 of the 19,400 pieces compared
//! a frame were the title's 174 MB heap buffer, four times whole, of which
//! shaders wrote some 280 pieces in eight minutes.

use std::sync::atomic::AtomicU64;

use super::*;

/// Lists stamped at most (three stamps each: start, middle, end).
const MOST: usize = 512;

struct Stamps {
    heap: ID3D12QueryHeap,
    buffer: ID3D12Resource,
    /// The mapping of `buffer`.
    back: usize,
    /// The lists stamped, by their place.
    lists: Vec<usize>,
    ticks_per_second: f64,
}

// SAFETY: free-threaded objects, and a mapping only read.
unsafe impl Send for Stamps {}

static STAMPS: Mutex<Option<Option<Stamps>>> = Mutex::new(None);

/// Nanoseconds on the card since the last line: sending up, comparing,
/// hashing what was sent up.
static SPENT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Calls `f` with the heap, the buffer and the place of `list`.
fn with(host: &Host, list: &ID3D12GraphicsCommandList, f: impl FnOnce(&ID3D12QueryHeap, &ID3D12Resource, u32)) {
    let mut stamps = STAMPS.lock().unwrap_or_else(|e| e.into_inner());
    let stamps = stamps.get_or_insert_with(|| {
        make(host).inspect_err(|e| tracing::warn!(error = %e, "our card lists are not timed")).ok()
    });
    let Some(s) = stamps else {
        return;
    };
    let key = list.as_raw() as usize;
    let at = match s.lists.iter().position(|&l| l == key) {
        Some(at) => at,
        None if s.lists.len() < MOST => {
            s.lists.push(key);
            s.lists.len() - 1
        }
        None => return,
    };
    f(&s.heap, &s.buffer, at as u32);
}

fn make(host: &Host) -> windows::core::Result<Stamps> {
    let Some((buffer, back)) = host.shared_buffer(24 * MOST as u64) else {
        return Err(windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY));
    };
    // SAFETY: plain object creation and query.
    unsafe {
        let mut heap: Option<ID3D12QueryHeap> = None;
        host.device.CreateQueryHeap(
            &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 3 * MOST as u32, NodeMask: 0 },
            &mut heap,
        )?;
        Ok(Stamps {
            heap: heap.ok_or_else(windows::core::Error::empty)?,
            buffer,
            back: back as usize,
            lists: Vec::new(),
            ticks_per_second: host.queue.GetTimestampFrequency()? as f64,
        })
    }
}

/// Stamps the start of `list`, open and empty.
pub(super) fn start(host: &Host, list: &ID3D12GraphicsCommandList) {
    // SAFETY: an open list; a stamp of the heap.
    with(host, list, |heap, _, at| unsafe { list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, 3 * at) });
}

/// Stamps the middle of `list`: what was sent up is there, the hashing follows.
pub(super) fn middle(host: &Host, list: &ID3D12GraphicsCommandList) {
    // SAFETY: an open list; a stamp of the heap.
    with(host, list, |heap, _, at| unsafe { list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, 3 * at + 1) });
}

/// Stamps the end of `list` (and its middle there too, unless `middled`),
/// before it closes, and resolves its stamps.
pub(super) fn end(host: &Host, list: &ID3D12GraphicsCommandList, middled: bool) {
    // SAFETY: an open list; three stamps of the heap, into their place of the buffer.
    with(host, list, |heap, buffer, at| unsafe {
        if !middled {
            list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, 3 * at + 1);
        }
        list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, 3 * at + 2);
        list.ResolveQueryData(heap, D3D12_QUERY_TYPE_TIMESTAMP, 3 * at, 3, buffer, u64::from(at) * 24);
    });
}

/// `list` ran and came back: its time goes to sending up (`compare` false)
/// or comparing.
pub(super) fn came_back(list: &ID3D12GraphicsCommandList, compare: bool) {
    let stamps = STAMPS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(Some(s)) = &*stamps else {
        return;
    };
    let Some(at) = s.lists.iter().position(|&l| l == list.as_raw() as usize) else {
        return;
    };
    // SAFETY: the mapping holds three stamps per place, written by the run.
    let [from, middle, to] = unsafe { std::ptr::read_volatile((s.back + at * 24) as *const [u64; 3]) };
    let ns = |a: u64, b: u64| (b.saturating_sub(a) as f64 * 1e9 / s.ticks_per_second) as u64;
    if from <= middle && middle <= to {
        if compare {
            SPENT[1].fetch_add(ns(from, to), Ordering::Relaxed);
        } else {
            SPENT[0].fetch_add(ns(from, middle), Ordering::Relaxed);
            SPENT[2].fetch_add(ns(middle, to), Ordering::Relaxed);
        }
    }
}

/// Pieces compared since the census line, per copy (its title address and
/// bytes), and the frames counted.
static COMPARED: Mutex<(Option<std::collections::HashMap<(u64, u64), u64>>, f64)> = Mutex::new((None, 0.0));

/// A compare pass over `pieces` pieces of the copy at `span` was recorded.
pub(super) fn compared(span: (u64, u64), pieces: u32) {
    let mut c = COMPARED.lock().unwrap_or_else(|e| e.into_inner());
    *c.0.get_or_insert_with(Default::default).entry(span).or_insert(0) += u64::from(pieces);
}

/// Per copy (its title address and bytes): the pieces the compare ever
/// flagged, and since the census line, pieces flagged and those flagged for
/// the first time.
#[allow(clippy::type_complexity)]
static FLAGGED: Mutex<Option<std::collections::HashMap<(u64, u64), (std::collections::HashSet<u32>, u64, u64)>>> = Mutex::new(None);

/// The compare flagged piece `piece` of the copy at `span`.
pub(super) fn flagged(span: (u64, u64), piece: u32) {
    let mut f = FLAGGED.lock().unwrap_or_else(|e| e.into_inner());
    let e = f.get_or_insert_with(Default::default).entry(span).or_default();
    e.1 += 1;
    if e.0.insert(piece) {
        e.2 += 1;
    }
}

/// Every five seconds or so, the copies compared most and those flagged most.
fn census(frames: f64) {
    let mut c = COMPARED.lock().unwrap_or_else(|e| e.into_inner());
    c.1 += frames;
    if c.1 < 5.0 * frames {
        return;
    }
    {
        let mut f = FLAGGED.lock().unwrap_or_else(|e| e.into_inner());
        let mut by: Vec<_> = f.get_or_insert_with(Default::default).iter_mut().map(|(k, v)| (*k, v.0.len(), std::mem::take(&mut v.1), std::mem::take(&mut v.2))).collect();
        by.sort_by_key(|b| std::cmp::Reverse(b.2));
        let top: Vec<String> = by
            .iter()
            .take(6)
            .map(|((start, len), seen, n, new)| format!("{start:#x} {} MB: {:.1} a frame, {seen} pieces ever, {new} new", len >> 20, *n as f64 / c.1))
            .collect();
        tracing::info!("pieces the compare flagged, by copy: {}", top.join("; "));
    }
    let (by, frames) = (c.0.take().unwrap_or_default(), std::mem::take(&mut c.1));
    let all: u64 = by.values().sum();
    let mut by: Vec<_> = by.into_iter().collect();
    by.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    let top: Vec<String> =
        by.iter().take(8).map(|((start, len), n)| format!("{start:#x} {} MB: {:.0}", len >> 20, *n as f64 / frames)).collect();
    tracing::info!("pieces compared per frame: {:.0} in {} copies; the most: {}", all as f64 / frames, by.len(), top.join(", "));
}

/// The frame-rate line's companion.
pub(super) fn line(frames: f64) {
    census(frames);
    let [up, compare, hash] = [0, 1, 2].map(|i| SPENT[i].swap(0, Ordering::Relaxed) as f64 / 1e6 / frames);
    if up + compare > 0.0 {
        tracing::info!(
            "the card's time in our lists for copies in its memory, per frame: {up:.2} ms sending up what changed, \
             {hash:.2} ms hashing it, {compare:.2} ms comparing after the submissions' lists"
        );
    }
}
