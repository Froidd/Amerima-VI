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

/// The source buffers are placed over a section in parts of this many bytes
/// (a buffer of 4 GB over the biggest section was not tried).
const PART: u64 = 256 << 20;

/// Bytes from `offset` of a section to the end of its part.
pub(crate) fn part_left(offset: u64) -> usize {
    (PART - offset % PART) as usize
}

/// A section opened as a heap, and the buffers placed over its parts.
struct Opened {
    section: usize,
    heap: ID3D12Heap,
    bytes: u64,
    parts: Vec<Option<ID3D12Resource>>,
}

/// Opened sections; and handles the host refused, not asked again.
struct Sections {
    opened: Vec<Opened>,
    refused: Vec<usize>,
    /// Sections the title let go: kept a while for lists still in the air.
    retired: Vec<(u64, Opened)>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Sections {}

static SECTIONS: Mutex<Sections> = Mutex::new(Sections { opened: Vec::new(), refused: Vec::new(), retired: Vec::new() });

/// Since the start: bytes and copies the card made for refreshes; pages
/// that could not go that way (no view known, a section not committed or
/// refused); copies taken whole by the CPU again after being declared
/// written.
pub(crate) static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// The buffer to copy `len` bytes at `offset` of `section` from, and the
/// offset in it; opens the section the first time. `None` if the host
/// refuses, or the bytes cross a part.
pub(crate) fn source(section: usize, offset: u64, len: u64) -> Option<(ID3D12Resource, u64)> {
    let part = offset / PART;
    if (offset + len.max(1) - 1) / PART != part {
        return None;
    }
    let mut s = SECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::host::now_ms();
    // Ten seconds after the title let one go, nothing in the air names it.
    s.retired.retain(|(at, _)| now < at + 10_000);
    if s.refused.contains(&section) {
        return None;
    }
    let device = &crate::host::host()?.device;
    let i = match s.opened.iter().position(|o| o.section == section) {
        Some(i) => i,
        None => {
            let bytes = crate::inplace::section_bytes(section)?;
            match crate::inplace::open(device, crate::inplace::From::Section(section)) {
                Ok(heap) => {
                    let parts = (0..bytes.div_ceil(PART)).map(|_| None).collect();
                    s.opened.push(Opened { section, heap, bytes, parts });
                    tracing::info!("uma dma: a section of {} MB of title memory opened as a heap", bytes >> 20);
                    s.opened.len() - 1
                }
                Err(e) => {
                    tracing::warn!(error = %e, mb = bytes >> 20, "uma dma: a section of title memory is not opened (its pages are copied by the CPU)");
                    s.refused.push(section);
                    return None;
                }
            }
        }
    };
    let o = &mut s.opened[i];
    let at = part * PART;
    if o.parts[part as usize].is_none() {
        let size = PART.min(o.bytes - at);
        match crate::inplace::place(device, &o.heap, at, size) {
            Ok(buffer) => {
                crate::host::name(&buffer, || format!("title memory section {section:#x} part {part}"));
                o.parts[part as usize] = Some(buffer);
            }
            Err(e) => {
                tracing::warn!(error = %e, "uma dma: no buffer over a part of a section");
                return None;
            }
        }
    }
    o.parts[part as usize].clone().map(|b| (b, offset - at))
}

/// The title let go of `section` (or its handle is given out again): its
/// heap is no source any more.
pub(crate) fn section_gone(section: usize) {
    let mut s = SECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    s.refused.retain(|&r| r != section);
    if let Some(i) = s.opened.iter().position(|o| o.section == section) {
        let gone = s.opened.swap_remove(i);
        s.retired.push((crate::host::now_ms(), gone));
    }
}

/// For the report: bytes and copies made, pages left to the CPU, copies
/// taken whole again, sections opened.
pub(crate) fn report() -> Option<String> {
    if !on() {
        return None;
    }
    static SEEN: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
    let d: Vec<u64> = (0..5)
        .map(|i| {
            let now = STATS[i].load(Ordering::Relaxed);
            now - SEEN[i].swap(now, Ordering::Relaxed)
        })
        .collect();
    let opened = SECTIONS.lock().unwrap_or_else(|e| e.into_inner()).opened.len();
    Some(format!(
        "uma dma, the last ten seconds: the card copied {} MB in {} copies for refreshes of card copies; {} pages left to the CPU (no view known, or a section not opened), {} not eligible runs, {} copies taken whole again after shaders were declared to write them; {opened} sections open",
        d[0] >> 20,
        d[1],
        d[2],
        d[3],
        d[4],
    ))
}
