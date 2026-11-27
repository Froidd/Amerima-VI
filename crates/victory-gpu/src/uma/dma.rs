//! Stage 3: card copies of title buffers brought up to date by the card
//! itself, from the title's own pages, instead of by the CPU
//! (`VICTORY_UMA_DMA=1`, with `VICTORY_UMA=1`; off by default until measured).
//!
//! Why: in the world the submitting thread spent 14 to 37 ms a frame on
//! "copies" (run I, 2026-11-27 19:23: 21 ms for 44 MB; run G: 31 to 51 ms
//! for 83 to 100 MB): for each page the title wrote, the CPU reads it
//! through the kernel (the pages are guarded), compares it with the copy's
//! CPU side dword by dword, writes the changed dwords there, and a copy on
//! the card then takes them from the CPU side. About 2.7 GB/s for some
//! 20,000 runs a frame.
//!
//! How: the title's page pool is sections of the PC's memory (`xmem`). Made
//! committed (`xmem` does so with this switch), each can be opened as a D3D12
//! heap (the probe of 2026-11-27 on the owner's driver: "a section made
//! committed (OpenExistingHeapFromFileMapping): ok", the card reading and
//! writing its bytes, guards and unmapping of views no matter). The runtime
//! tells us which view of which section shows each title address
//! (`crate::inplace::section_page`). A refresh of a card copy then records,
//! per page written, a copy from the section's bytes to the copy's card
//! side, and the card does it before the submission's lists
//! (`Host::card_before`), over the bus: ~11-12 GB/s measured, and the CPU
//! does nothing but write down the copy.
//!
//! What it holds to (`Shadow::take_by_dma`): only card copies of title
//! buffers that no shader was ever declared to write. Their CPU side is then
//! not brought up to date, and nothing reads it: landings, merges under shader
//! writes and the copy-back compare only exist for copies shaders write. A
//! copy declared written later is taken whole by the CPU again from then on.
//! Windows outside buffers and title memory by address are left as they are
//! (their CPU sides are read: `Shadow::resend`).
//!
//! Timing: the card reads the pages when the copy runs, not when the
//! submission was prepared. What the title writes in between goes up too,
//! and the write watch has the page as written again for the next refresh.
//! The title does not write what submissions in the air read (the same holds
//! for the windows the card reads in the PC's memory today).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::{ID3D12Heap, ID3D12Resource};

/// `VICTORY_UMA_DMA=1` (and [`super::on`]).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::on() && crate::switch::on("VICTORY_UMA_DMA"))
}

/// `VICTORY_UMA_DMA_WRITTEN=1` (with [`on`]): card copies shaders write are
/// refreshed by the card too, and every copy the card makes goes through the
/// copy's CPU side ([`CardCopy::via_cpu_side`]).
///
/// The copy-back of shader writes (`Shadow::card_merge`, `card_merge_relay`)
/// tells a shader's bytes from the title's by comparing what the card holds
/// after the shaders with the copy's CPU side, which must hold exactly what
/// the card held before them. So the card copies the title's pages into the
/// CPU side and from there to the card side, in that order, in one list: the
/// two are the same bytes by construction, and the CPU reads nothing. Ranges
/// that shaders of submissions in the air may write (`writes_pending_in`)
/// stay with the CPU (there the title's bytes are put in under the shaders'
/// writes). The ranges are noted as sent, as the CPU's are, so that a fetch
/// older than them does not land over them (`SentRuns`).
///
/// Off by default: run J showed some 60,000 runs every ten seconds that only
/// this would take, and what it changes is how shader writes come back.
pub(crate) fn written_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on() && crate::switch::on("VICTORY_UMA_DMA_WRITTEN"))
}

/// Whether the title's page pool is made of committed sections: with
/// [`on`], and on its own with [`super::on`] unless `VICTORY_UMA_COMMIT=0`.
///
/// Run J (2026-11-27 19:40, `VICTORY_UMA_DMA=1`): world frames p50 81 ms
/// (113 in run I, 107 in run H), the submitting thread 87 ms a frame
/// against 101, its copies 16 ms against 21; but the card copied less than
/// 1 MB every ten seconds (60,000 runs not eligible, of copies shaders
/// write, and 7,000-8,500 pages without a section view). What changed for
/// all the rest is that the sections are committed: the kernel reads of
/// guarded title pages (`crate::host::copy_mapped`) no longer meet pages
/// never committed, which fail a read and have it taken apart. Not proven:
/// to be told apart from the heaps by a run with this alone. The opened
/// heaps themselves held some 4.5 GB of the PC's memory the system counts
/// shared with the card (14.4 GB of 15.5 in use), and textures went missing.
pub(crate) fn sections_committed() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on() || (super::on() && std::env::var_os("VICTORY_UMA_COMMIT").is_none_or(|v| v != "0")))
}

/// A copy the card makes: `len` bytes from `src` at `src_offset` (a buffer
/// over a part of a section, [`source`]) to offset `to` of a copy's card
/// side. The source is found when the copy is noted, so that recording it
/// cannot fail: a range whose pages have no source is taken by the CPU.
#[derive(Clone)]
pub(crate) struct CardCopy {
    pub(crate) to: usize,
    pub(crate) src: ID3D12Resource,
    pub(crate) src_offset: u64,
    pub(crate) len: usize,
    /// Into the copy's CPU side first, and from there to the card side
    /// ([`written_on`]).
    pub(crate) via_cpu_side: bool,
}

/// The parts of a section opened on their own, a heap each, in bytes.
///
/// A heap opened on a whole section counted all of it against the PC memory
/// the system gives the card, used or not: the three sections of the title's
/// page pool are 4.46 GB, and with the texture staging of the world's
/// loading that budget (15.5 GB) ran out and a command list could not be
/// made (run L, 2026-11-27 20:13: `E_OUTOFMEMORY`, the run ended). Now only
/// the parts the card copies from are opened, from our own view of the
/// section (`crate::inplace::whole_view`; `OpenExistingHeapFromAddress1`
/// takes a committed view of a section, the probe says), while that budget
/// and the PC's memory keep room ([`room`]).
const PART: u64 = 16 << 20;

/// Bytes from `offset` of a section to the end of its part.
pub(crate) fn part_left(offset: u64) -> usize {
    (PART - offset % PART) as usize
}

/// The most bytes of parts open at once (`VICTORY_UMA_DMA_MB`, 512): a part
/// opened from an address is locked into the PC's memory whole.
fn most() -> u64 {
    static MB: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MB.get_or_init(|| std::env::var("VICTORY_UMA_DMA_MB").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(512)) << 20
}

/// Whether a part of `size` bytes may be opened now: the PC memory the
/// system counts shared with the card keeps 1.5 GiB of its budget, and the
/// PC keeps 2 GiB free.
fn room(size: u64) -> bool {
    let shared = crate::host::host()
        .and_then(|h| h.video_memory())
        .is_none_or(|[_, _, budget, used]| used + size + (3 << 29) <= budget);
    shared && crate::residency::headroom().is_none_or(|free| free > (2 << 30) + size)
}

enum Part {
    /// The heap over the part, a buffer over all of the heap, its bytes, and
    /// when a copy last came from it (`crate::host::now_ms`).
    Open(ID3D12Heap, ID3D12Resource, u64, u64),
    /// Not opened; not asked again before this moment (`crate::host::now_ms`).
    Refused(u64),
}

struct Sections {
    /// By section and the offset of the part.
    parts: std::collections::HashMap<(usize, u64), Part>,
    /// Bytes of the parts open.
    bytes: u64,
    /// Sections of which we have no view of our own.
    viewless: Vec<usize>,
    /// Parts of sections the title let go: kept a while for lists in the air.
    retired: Vec<(u64, Part)>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Sections {}

static SECTIONS: std::sync::LazyLock<Mutex<Sections>> = std::sync::LazyLock::new(|| {
    Mutex::new(Sections { parts: std::collections::HashMap::new(), bytes: 0, viewless: Vec::new(), retired: Vec::new() })
});

/// Since the start: bytes and copies the card made for refreshes; pages
/// that could not go that way (no view known, a section not committed, no
/// part opened); runs not eligible; copies taken whole by the CPU again
/// after being declared written; parts closed for others ([`make_room`]).
pub(crate) static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// A part no copy came from for this long may be closed for another.
const IDLE_MS: u64 = 2000;

/// Closes the parts no copy came from for [`IDLE_MS`], the longest idle
/// first, until `size` more bytes fit under [`most`]. Closed parts are kept
/// ten seconds (`retired`) for lists in the air that still copy from them.
///
/// Runs O and P (2026-11-27, rays on) opened 32 parts, 505 of the 512 MB,
/// early, and kept them: 5,500 to 7,000 pages a second went on to the CPU
/// for want of a part, while the parts the title wrote then were others.
fn make_room(s: &mut Sections, size: u64, now: u64) {
    while s.bytes + size > most() {
        let idlest = s
            .parts
            .iter()
            .filter_map(|(key, part)| match part {
                Part::Open(_, _, _, used) if now >= used + IDLE_MS => Some((*used, *key)),
                _ => None,
            })
            .min();
        let Some((_, key)) = idlest else {
            return;
        };
        if let Some(part) = s.parts.remove(&key) {
            if let Part::Open(_, _, bytes, _) = &part {
                s.bytes = s.bytes.saturating_sub(*bytes);
            }
            s.retired.push((now, part));
            STATS[5].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// The buffer to copy `len` bytes at `offset` of `section` from, and the
/// offset in it; opens the part the first time ([`PART`], [`room`]). `None`
/// if it is not opened, or the bytes cross a part.
pub(crate) fn source(section: usize, offset: u64, len: u64) -> Option<(ID3D12Resource, u64)> {
    let part = offset / PART;
    if (offset + len.max(1) - 1) / PART != part {
        return None;
    }
    let at = part * PART;
    let mut s = SECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::host::now_ms();
    // Ten seconds after the title let one go, nothing in the air names it.
    s.retired.retain(|(gone, _)| now < gone + 10_000);
    match s.parts.get_mut(&(section, at)) {
        Some(Part::Open(_, buffer, _, used)) => {
            *used = now;
            return Some((buffer.clone(), offset - at));
        }
        Some(Part::Refused(until)) if now < *until => return None,
        _ => {}
    }
    if s.viewless.contains(&section) {
        return None;
    }
    let bytes = crate::inplace::section_bytes(section)?;
    let size = PART.min(bytes.saturating_sub(at));
    if size == 0 {
        return None;
    }
    // (Asked again a second later.)
    if s.bytes + size > most() {
        make_room(&mut s, size, now);
    }
    if s.bytes + size > most() || !room(size) {
        s.parts.insert((section, at), Part::Refused(now + 1000));
        return None;
    }
    let Some(base) = crate::inplace::whole_view(section) else {
        s.viewless.push(section);
        return None;
    };
    let device = &crate::host::host()?.device;
    let opened = crate::inplace::open(device, crate::inplace::From::Part(base + at as usize, size as usize))
        .and_then(|heap| crate::inplace::place(device, &heap, 0, size).map(|buffer| (heap, buffer)));
    match opened {
        Ok((heap, buffer)) => {
            crate::host::name(&buffer, || format!("title memory section {section:#x} at {at:#x}"));
            s.bytes += size;
            s.parts.insert((section, at), Part::Open(heap, buffer.clone(), size, now));
            Some((buffer, offset - at))
        }
        Err(e) => {
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(error = %e, "uma dma: a part of a section of title memory is not opened (its pages are copied by the CPU)");
            }
            s.parts.insert((section, at), Part::Refused(now + 10_000));
            None
        }
    }
}

/// The title let go of `section` (or its handle is given out again): its
/// parts are no source any more.
///
/// shortcut: our own view of the section cannot be unmapped while heaps
/// opened on it stand (`crate::inplace::title_memory_section_gone` tries at
/// once and fails then): it stays mapped, and the section's memory with it.
/// The title's page pool is made once and kept.
pub(crate) fn section_gone(section: usize) {
    let mut s = SECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    s.viewless.retain(|&v| v != section);
    let keys: Vec<(usize, u64)> = s.parts.keys().filter(|k| k.0 == section).copied().collect();
    let now = crate::host::now_ms();
    for key in keys {
        if let Some(part) = s.parts.remove(&key) {
            if let Part::Open(_, _, size, _) = &part {
                s.bytes = s.bytes.saturating_sub(*size);
            }
            s.retired.push((now, part));
        }
    }
}

/// For the report: bytes and copies made, pages left to the CPU, copies
/// taken whole again, sections opened.
pub(crate) fn report() -> Option<String> {
    if !on() {
        return None;
    }
    static SEEN: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
    let d: Vec<u64> = (0..6)
        .map(|i| {
            let now = STATS[i].load(Ordering::Relaxed);
            now - SEEN[i].swap(now, Ordering::Relaxed)
        })
        .collect();
    let (parts, bytes) = {
        let s = SECTIONS.lock().unwrap_or_else(|e| e.into_inner());
        (s.parts.values().filter(|p| matches!(p, Part::Open(..))).count(), s.bytes)
    };
    Some(format!(
        "uma dma, the last ten seconds: the card copied {} MB in {} copies for refreshes of card copies; {} pages left to the CPU (no view known, a section not committed, or no part opened), {} not eligible runs, {} copies taken whole again after shaders were declared to write them; {parts} parts of sections open, {} MB of at most {} MB, {} closed for others",
        d[0] >> 20,
        d[1],
        d[2],
        d[3],
        d[4],
        bytes >> 20,
        most() >> 20,
        d[5],
    ))
}
