//! What the host's submissions are (diagnostics, `VICTORY_SUBMIT_STATS=1`):
//! for each, where it comes from (a title submission run at once, by the
//! title's queue; a part of one held behind a wait for a memory value; the
//! present), how long the card was busy with it and
//! idle before it (GPU timestamps at its start, before the copies to the
//! card that go ahead of it, and at its end), how long the submitting
//! thread waited for it, and whether anything of it goes back to the title
//! (ranges shaders wrote, values written when it is done). The frame line
//! is some forty submissions a frame in the opening, each waited for
//! (`crate::host`): this says which of them the title forces and which
//! only follow from how we run its queues.
//!
//! Submissions sent ahead with the relay are stamped too: their stamps
//! are read once the host has seen them finish. A timing run's are not.

use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

/// Where a submission comes from: other (none named), the title's queue
/// of kind 0 to 3 (graphics, compute, copy, other), a held part, a held
/// part run at a present, the present's copy.
pub(crate) const OTHER: u8 = 0;
pub(crate) const HELD: u8 = 5;
pub(crate) const HELD_AT_PRESENT: u8 = 6;
pub(crate) const PRESENT: u8 = 7;
const ORIGINS: usize = 8;

fn name(origin: usize) -> String {
    match origin {
        1..=4 => format!("title queue kind {}", origin - 1),
        5 => "held part".into(),
        6 => "held part at a present".into(),
        7 => "present".into(),
        _ => "other".into(),
    }
}

/// The title's queue of `kind` as an origin.
pub(crate) fn title(kind: u32) -> u8 {
    1 + kind.min(3) as u8
}

/// Whether the statistics are kept.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SUBMIT_STATS").is_some_and(|v| v == "1"))
}

thread_local! {
    static ORIGIN: Cell<u8> = const { Cell::new(OTHER) };
}

/// Names the origin of the submissions this thread makes until the guard
/// goes.
pub(crate) fn origin(origin: u8) -> impl Drop {
    struct Restore(u8);
    impl Drop for Restore {
        fn drop(&mut self) {
            ORIGIN.with(|o| o.set(self.0));
        }
    }
    Restore(ORIGIN.with(|o| o.replace(origin)))
}

/// Four timestamps per submission and the lists that write them, made
/// once, in [`SLOTS`] slots (submissions sent ahead with the relay are in
/// the air together): the submission's start (before our copies to the
/// card's memory and their rehash, `Host::card_before`), the start of the
/// title's lists, their end (before our compare of what shaders wrote),
/// and the submission's end, which also resolves the slot's four.
struct Stamps {
    lists: Vec<[ID3D12GraphicsCommandList; STAMPS]>,
    _allocators: Vec<ID3D12CommandAllocator>,
    _heap: ID3D12QueryHeap,
    _back: ID3D12Resource,
    data: usize,
    frequency: u64,
}

const STAMPS: usize = 4;
/// Slots of stamps: more than the submissions a frame has in the air.
const SLOTS: usize = 128;
/// The stamp lists of a slot: the start, the title's lists' start and end,
/// the end.
pub(crate) const START: usize = 0;
pub(crate) const LISTS: usize = 1;
pub(crate) const LISTS_END: usize = 2;
pub(crate) const END: usize = 3;

// SAFETY: D3D12 objects are free-threaded; a slot's lists are executed
// only under the submission lock, and again only once its stamps are read.
unsafe impl Send for Stamps {}
// SAFETY: as above.
unsafe impl Sync for Stamps {}

static MADE: std::sync::OnceLock<Option<Stamps>> = std::sync::OnceLock::new();

/// The stamps, made at the first stamped submission on `queue`.
fn stamps_on(queue: &ID3D12CommandQueue) -> Option<&'static Stamps> {
    MADE.get_or_init(|| make(queue)).as_ref()
}

fn stamps() -> Option<&'static Stamps> {
    MADE.get()?.as_ref()
}

fn make(queue: &ID3D12CommandQueue) -> Option<Stamps> {
    let host = crate::host::host()?;
    let device = &host.device;
    let readback = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: 8 * (STAMPS * SLOTS) as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut heap: Option<ID3D12QueryHeap> = None;
    let mut back: Option<ID3D12Resource> = None;
    // SAFETY: plain object creation and recording into our own new lists.
    unsafe {
        let count = (STAMPS * SLOTS) as u32;
        device
            .CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: count, NodeMask: 0 }, &mut heap)
            .ok()?;
        device
            .CreateCommittedResource(&readback, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)
            .ok()?;
        let (heap, back) = (heap?, back?);
        let mut data = std::ptr::null_mut();
        back.Map(0, None, Some(&mut data)).ok()?;
        let mut allocators = Vec::new();
        let mut lists = Vec::new();
        for slot in 0..SLOTS {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).ok()?;
            let mut four = Vec::new();
            for k in 0..STAMPS {
                let at = (slot * STAMPS + k) as u32;
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).ok()?;
                list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, at);
                if k == END {
                    let first = (slot * STAMPS) as u32;
                    list.ResolveQueryData(&heap, D3D12_QUERY_TYPE_TIMESTAMP, first, STAMPS as u32, &back, 8 * u64::from(first));
                }
                list.Close().ok()?;
                four.push(list);
            }
            allocators.push(allocator);
            lists.push(four.try_into().ok()?);
        }
        let frequency = queue.GetTimestampFrequency().ok()?.max(1);
        Some(Stamps { lists, _allocators: allocators, _heap: heap, _back: back, data: data as usize, frequency })
    }
}

/// What a stamped submission was, until its stamps are read: its number
/// among the host's submissions (0 when it was waited for at once), slot,
/// origin, lists and whether something of it goes back to the title.
struct Pending {
    number: u64,
    slot: usize,
    origin: usize,
    lists: usize,
    back: bool,
    waited: u64,
}

/// Stamped submissions not read yet, in the order they were sent, and the
/// next slot to take.
static PENDING: Mutex<(std::collections::VecDeque<Pending>, usize)> = Mutex::new((std::collections::VecDeque::new(), 0));

/// Before a submission: the slot it takes, if the statistics are kept
/// and one is free (none stamped and unread holds it). Its [`START`] list
/// goes on the queue just ahead of the copies to the card that precede
/// the submission's lists, or just ahead of the lists if there are none
/// (`Host::card_before`).
pub(crate) fn begin(queue: &ID3D12CommandQueue) -> Option<usize> {
    if !on() {
        return None;
    }
    stamps_on(queue)?;
    let slot = {
        let pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        let slot = pending.1;
        if pending.0.iter().any(|p| p.slot == slot) {
            return None;
        }
        slot
    };
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).1 = (slot + 1) % SLOTS;
    Some(slot)
}

/// The list that writes stamp `k` of `slot` ([`LISTS`], [`LISTS_END`],
/// [`END`]: it goes at that place among the submission's lists).
pub(crate) fn stamp(slot: usize, k: usize) -> Option<ID3D12CommandList> {
    stamps()?.lists.get(slot)?.get(k)?.cast().ok()
}

/// A submission stamped in `slot` went to the card: `number` among the
/// host's submissions if it was sent ahead (its stamps are read once the
/// host has seen it finish), 0 if it was waited for (`waited`
/// microseconds) and has run. `lists` host lists; `back`: something of it
/// goes back to the title.
pub(crate) fn sent(slot: usize, number: u64, lists: usize, back: bool, waited: u64) {
    let origin = usize::from(ORIGIN.with(Cell::get)).min(ORIGINS - 1);
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).0.push_back(Pending { number, slot, origin, lists, back, waited });
    read(0);
}

/// A submission not stamped (no slot free, or not on): counted only.
pub(crate) fn unstamped(lists: usize, back: bool, waited: u64) {
    if !on() {
        return;
    }
    let origin = usize::from(ORIGIN.with(Cell::get)).min(ORIGINS - 1);
    let mut by = BY.lock().unwrap_or_else(|e| e.into_inner());
    let row = &mut by[origin];
    row[0] += 1;
    row[1] += lists as u64;
    row[2] += waited;
    row[5] += u64::from(back);
}

/// Per origin: submissions, lists, microseconds waited, of the card busy,
/// of the card idle before them, those that hand something back, and of
/// the card busy: with our copies to its memory (and their rehash), with
/// the title's lists, with our compare after them.
static BY: Mutex<[[u64; 9]; ORIGINS]> = Mutex::new([[0; 9]; ORIGINS]);
/// The end stamp of the last submission read, in ticks.
static LAST_END: AtomicU64 = AtomicU64::new(0);

/// Reads the stamps of the submissions that have finished, in order:
/// those waited for, and those sent ahead up to `finished` (the host's
/// last finished submission; 0 reads only the ones waited for, and any
/// before them).
pub(crate) fn read(finished: u64) {
    let Some(s) = stamps() else {
        return;
    };
    let finished = finished.max(crate::host::finished());
    loop {
        let p = {
            let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
            match pending.0.front() {
                Some(p) if p.number == 0 || p.number <= finished => pending.0.pop_front(),
                _ => None,
            }
        };
        let Some(p) = p else {
            break;
        };
        // SAFETY: the read-back's stamps of the slot; its submission has
        // finished.
        let t: [u64; STAMPS] = std::array::from_fn(|k| unsafe { (s.data as *const u64).add(p.slot * STAMPS + k).read_volatile() });
        let us = |ticks: u64| ticks.saturating_mul(1_000_000) / s.frequency;
        let mut times = [0u64; 5];
        times[0] = us(t[END].saturating_sub(t[START]));
        let last = LAST_END.swap(t[END], Ordering::Relaxed);
        // Idle only within a frame's run of submissions: a gap over 50 ms
        // is a present or a load, not a gap between two submissions.
        if last > 0 && t[START] > last && us(t[START] - last) < 50_000 {
            times[1] = us(t[START] - last);
        }
        times[2] = us(t[LISTS].saturating_sub(t[START]));
        times[3] = us(t[LISTS_END].saturating_sub(t[LISTS]));
        times[4] = us(t[END].saturating_sub(t[LISTS_END]));
        let mut by = BY.lock().unwrap_or_else(|e| e.into_inner());
        let row = &mut by[p.origin];
        row[0] += 1;
        row[1] += p.lists as u64;
        row[2] += p.waited;
        row[3] += times[0];
        row[4] += times[1];
        row[5] += u64::from(p.back);
        row[6] += times[2];
        row[7] += times[3];
        row[8] += times[4];
    }
}

/// The line per frame (with the frame line), and the counts start again.
pub(crate) fn log(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    read(0);
    let by = std::mem::take(&mut *BY.lock().unwrap_or_else(|e| e.into_inner()));
    let all: Vec<String> = by
        .iter()
        .enumerate()
        .filter(|(_, r)| r[0] > 0)
        .map(|(o, r)| {
            let per = |v: u64| v as f64 / frames;
            format!(
                "{}: {:.1} submissions ({:.1} lists, {:.1} handing back), waited {:.1} ms, card busy {:.1} ms \
                 (our copies up {:.1}, the title's lists {:.1}, our compare {:.1}), idle before them {:.1} ms",
                name(o),
                per(r[0]),
                per(r[1]),
                per(r[5]),
                per(r[2]) / 1e3,
                per(r[3]) / 1e3,
                per(r[6]) / 1e3,
                per(r[7]) / 1e3,
                per(r[8]) / 1e3,
                per(r[4]) / 1e3
            )
        })
        .collect();
    tracing::info!("  submissions per frame by origin: {}", all.join("; "));
}
