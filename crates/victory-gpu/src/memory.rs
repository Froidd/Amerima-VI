//! Title memory by address, for translated shaders that read and write
//! through raw 40-bit addresses (`victory_shader::emit::SLOT_MEMORY`: the
//! console's ray-tracing structure builder and the programs that walk its
//! structures; the structures themselves lie in plain title memory, in no
//! buffer object).
//!
//! The copies are the ones every other access uses ([`crate::shadow`]: a
//! title buffer's copy, or the 4 MiB window of memory outside buffers), so
//! a root view and a raw address reach the same host bytes. This module
//! keeps what a shader needs to find them:
//!
//! - the **directory**: per 64 KiB page of title address space the number
//!   of the copy that holds the page (0: none) and the page's byte offset
//!   in it; one buffer for all lists, entries only ever go from empty to
//!   filled;
//! - per view heap a run of slots with a raw unordered access view of each
//!   numbered copy (slot 0 of the run: a null view, for pages without a
//!   copy);
//! - the **faults**: the page numbers shaders found empty, read back here
//!   once a frame, so the copies exist from the next frame on. A pointer a
//!   shader takes out of memory cannot be known before it runs; the
//!   addresses a dispatch is given as root views are made ready before it.
//!
//! **A page that is not there when a shader touches it is a lost access**:
//! the read gives 0, the store is dropped, and the fault note only helps
//! the next frame. For the structure builder that is the same as a dropped
//! stage, so before a dispatch the host makes ready everything it can see
//! the dispatch name: the whole copy around each root view, around each
//! pair of root constants that is a title address and around each root
//! constant that is one in 256-byte units (the builder passes structures
//! all three ways), and the 4 MiB after each (a structure may cross a
//! window's end).
//! shortcut: what a stage reaches only through pointers it reads out of
//! memory (InitHeaders' table of structure addresses, LoadInstances'
//! instance records) is not made ready unless something else named it;
//! the fault count in the log says whether that happens. It does, in the
//! builder's first frames (run `bvh-m4`, 2026-11-25: 819, 386, 77 pages in
//! its first three frames with faults, then 0 to 46 a frame), and nine in
//! ten of those pages lie in allocations of the title no copy was in yet
//! (mostly views of physical pages a few MiB each), so naming the whole
//! allocation around each address named would not have caught them. What
//! would: shaders reading title memory in place (`crate::inplace`), which
//! the page pool's reserved section does not allow today.
//!
//! What the world asks for (runs `bvh-m3`, `bvh-m4`, quarantined builder):
//! one builder program (compute f6e47efa50226beb, eight root views and 14
//! root constants a dispatch) names some 1,000 windows in its first frame;
//! the numbered copies level off at 3,000-3,800 (13-15 GB, nearly all 4 MiB
//! windows) in 1,900-2,400 of the title's allocations, the biggest a
//! 6.2 GB view of the page pool and private blocks of 2.2, 1.2, 0.6 and 0.6
//! GB. With 1,023 numbers the last were given out within a second of the
//! builder's first dispatch and every later page read zeros; [`COPIES`] is
//! 8,191 now (heap slots of the dynamic run, 8,192 of 262,144).
//!
//! shortcut: a copy that is numbered is kept for the rest of the run (host
//! memory: 4 MiB a window, 13-15 GB in the runs above). Every list that
//! dispatches such a shader brings all numbered copies up to date once
//! (what the title wrote since: 380-450 MB a frame in those runs, the bulk
//! of 360-630 ms of copies), again after a step of the list that writes
//! title memory, and for copies numbered since by any list. A list whose
//! shader can store by address (`global_` stores and atomics,
//! `pipeline::stores_by_address`) declares all of them written: their bytes
//! are kept before the submission and compared after it. A shader that only
//! reads by address declares none (what it writes through root views is
//! declared where those are bound): before that rule a dozen dispatches a
//! frame of programs outside the (quarantined) builder that store only
//! through views declared all of them, 17-26 GB a frame, and a frame took
//! 4.7-6.2 s, 2.0-2.6 s of it copying back; after it 0.8-1.2 s with 65-75 ms
//! copying back. A dirty-page mask written by the shader would bound what a
//! storing list declares too (fxceless/victory-fork#346 marks whole copies).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use victory_shader::emit::{MEMORY_FAULTS, MEMORY_PAGES};
use windows::Win32::Graphics::Direct3D12::*;

use crate::descriptor::host::HostHeap;
use crate::host::{HostList, host};
use crate::shadow::Shadow;

/// Copies that can be numbered (the run of heap slots is one longer). A
/// listed frame of the opening cutscene names about 50 windows.
const COPIES: u32 = 8191;

/// The numbers there are: [`COPIES`], or `VICTORY_MEMORY_COPIES` (for
/// measuring what the world asks for).
fn copies_max() -> u32 {
    static N: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("VICTORY_MEMORY_COPIES").ok().and_then(|v| v.trim().parse().ok()).filter(|&n| n > 0).unwrap_or(COPIES)
    })
}
/// A window of memory outside buffers (`shadow.rs`).
const CELL: u64 = 4 << 20;
/// A directory page.
const PAGE: u64 = 1 << 16;

struct Memory {
    /// Buffer, its mapping, its GPU address.
    directory: (ID3D12Resource, *mut u32, u64),
    faults: (ID3D12Resource, *mut u32, u64),
    /// Copy `n` is `copies[n - 1]`.
    copies: Vec<Arc<Shadow>>,
    /// Per host view heap (by address): the first slot of its run, and how
    /// many copies have their view there.
    heaps: HashMap<usize, (u32, u32)>,
    /// The frame the faults were last read in.
    frame: u64,
    /// Pages asked for this frame that are not the title's memory.
    refused: std::collections::HashSet<u64>,
    /// What the memory line counts ([`Stats`]).
    stats: Stats,
    /// The title's allocations (base addresses) that hold a numbered copy.
    bases: std::collections::HashSet<u64>,
}

/// What Windows says of `at`: its allocation's base, and a word for its
/// state (free, reserved, committed) and type (private, mapped, image).
fn region(at: u64) -> (u64, &'static str) {
    use windows_sys::Win32::System::Memory as mem;
    // SAFETY: plain data filled in by the query.
    let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { mem::VirtualQuery(at as *const std::ffi::c_void, &mut info, size_of_val(&info)) };
    if n == 0 {
        return (0, "unknown");
    }
    let what = match (info.State, info.Type) {
        (mem::MEM_FREE, _) => "free",
        (mem::MEM_RESERVE, mem::MEM_PRIVATE) => "reserved private",
        (mem::MEM_RESERVE, mem::MEM_MAPPED) => "reserved mapped",
        (mem::MEM_RESERVE, _) => "reserved",
        (mem::MEM_COMMIT, mem::MEM_PRIVATE) => "committed private",
        (mem::MEM_COMMIT, mem::MEM_MAPPED) => "committed mapped",
        (mem::MEM_COMMIT, _) => "committed",
        _ => "?",
    };
    (info.AllocationBase as u64, what)
}

/// Why a page asked for got no copy, or that it got one ([`Memory::map`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mapped {
    /// It had one already, or got one now.
    Yes,
    /// Past the directory (a title address of 128 GiB or more).
    Past,
    /// Not memory the title has committed.
    NotTitle,
    /// Title memory no copy can hold (no buffer around it holds the whole
    /// page, and no window).
    NoCopy,
    /// The copy around it cannot take unordered access.
    NoUav,
    /// Every number is given.
    Full,
}

impl Mapped {
    fn index(self) -> usize {
        match self {
            Mapped::Yes => 0,
            Mapped::Past => 1,
            Mapped::NotTitle => 2,
            Mapped::NoCopy => 3,
            Mapped::NoUav => 4,
            Mapped::Full => 5,
        }
    }
}

/// Counts for the memory line ([`Memory::line`]): per frame, reset when
/// the line is written.
#[derive(Default)]
struct Stats {
    /// `ready` calls, and of them with stores copied back, and by the
    /// structure builder's pipelines.
    calls: u64,
    writing: u64,
    builder: u64,
    /// By pipeline (its name): calls, copies it had numbered.
    by: HashMap<String, (u64, u64)>,
    /// Pipelines outside the structure builder that called.
    others: std::collections::BTreeSet<String>,
    /// Copies numbered, by what named them: a root view, a root constant,
    /// a page a shader found empty; and their bytes.
    new: [u64; 3],
    new_bytes: u64,
    /// Pages shaders found empty, by what became of them ([`Mapped`]).
    faults: [u64; 6],
    /// A few of those that got no copy, with the reason and what Windows
    /// says the address is.
    lost: Vec<(u64, Mapped, &'static str)>,
    /// Pages shaders found empty in an allocation of the title that had a
    /// numbered copy already, and in one that had none.
    fault_known: u64,
    fault_new: u64,
    /// Bytes of copies declared to be brought up to date, and declared
    /// written (compared and copied back).
    refreshed: u64,
    written: u64,
    /// Frames with any of the above so far.
    frames: u64,
}

// SAFETY: the mappings are of buffers the struct owns; all access is under
// the mutex.
unsafe impl Send for Memory {}

static MEMORY: Mutex<Option<Memory>> = Mutex::new(None);

/// What a draw binds.
pub(crate) struct Ready {
    pub(crate) directory: u64,
    pub(crate) faults: u64,
    /// The view heap slot of the null view; copy `n`'s view is `n` further.
    pub(crate) base: u32,
}

impl Memory {
    fn new() -> Option<Memory> {
        let host = host()?;
        let make = |dwords: u64, what: &str| {
            let (buffer, data) = host.shared_buffer(dwords * 4)?;
            crate::host::name(&buffer, || format!("title memory by address: {what}"));
            // SAFETY: a fresh mapping of at least that many bytes.
            unsafe { std::ptr::write_bytes(data, 0, (dwords * 4) as usize) };
            // SAFETY: a live buffer.
            let gpu = unsafe { buffer.GetGPUVirtualAddress() };
            Some((buffer, data.cast::<u32>(), gpu))
        };
        tracing::info!("title memory by address: a shader reads or writes through raw addresses");
        Some(Memory {
            directory: make(u64::from(MEMORY_PAGES) * 2, "directory")?,
            faults: make(u64::from(MEMORY_FAULTS), "faults")?,
            copies: Vec::new(),
            heaps: HashMap::new(),
            frame: u64::MAX,
            refused: Default::default(),
            stats: Stats::default(),
            bases: Default::default(),
        })
    }

    /// Gives the page of `address` its copy, if it has none and the memory
    /// is the title's.
    fn map(&mut self, address: u64) -> Mapped {
        let page = address / PAGE;
        // The last entry stays empty: addresses past the directory read it.
        if page >= u64::from(MEMORY_PAGES) - 1 {
            return Mapped::Past;
        }
        // SAFETY: inside the directory's mapping.
        let entry = unsafe { self.directory.1.add(page as usize * 2) };
        // SAFETY: as above.
        if unsafe { entry.read() } != 0 {
            return Mapped::Yes;
        }
        let start = page * PAGE;
        // A shader's pointer, or a constant taken for an address, may be
        // anything: only memory the title has.
        if self.refused.contains(&page) {
            return Mapped::NotTitle;
        }
        if !crate::texture::committed(start as *const u8, PAGE as usize) {
            self.refused.insert(page);
            return Mapped::NotTitle;
        }
        // The copy a root view at that address would get; a buffer that
        // ends inside the page is passed over for what holds all of it.
        let whole = |s: &Arc<Shadow>| s.offset_in(start).is_some_and(|_| s.left(start) >= PAGE);
        let Some(shadow) = crate::shadow::find(start, 1)
            .filter(whole)
            .or_else(|| crate::shadow::find(start, PAGE).filter(whole))
        else {
            return Mapped::NoCopy;
        };
        // SAFETY: a live buffer.
        let flags = unsafe { shadow.buffer.GetDesc() }.Flags;
        if flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
            return Mapped::NoUav;
        }
        let n = match self.copies.iter().position(|c| Arc::ptr_eq(c, &shadow)) {
            Some(n) => n,
            None if self.copies.len() < copies_max() as usize => {
                self.copies.push(shadow.clone());
                self.bases.insert(region(shadow.span().0).0);
                let n = self.copies.len() - 1;
                // Every page the copy holds whole, not only the one asked
                // for: a structure is more than 64 KiB.
                // shortcut: a page of a title buffer inside this one that
                // has a copy of its own is given this copy too.
                let (first, len) = shadow.span();
                let mut at = first.next_multiple_of(PAGE);
                while at + PAGE <= first + len && at / PAGE < u64::from(MEMORY_PAGES) - 1 {
                    // SAFETY: inside the directory's mapping.
                    let other = unsafe { self.directory.1.add((at / PAGE) as usize * 2) };
                    // SAFETY: as above; the offset first, as below.
                    unsafe {
                        if other.read() == 0 {
                            other.add(1).write_volatile((at - first) as u32);
                            other.write_volatile(n as u32 + 1);
                        }
                    }
                    at += PAGE;
                }
                n
            }
            None => {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| {
                    tracing::warn!(COPIES = copies_max(), "title memory by address: no number left for another copy; its pages read zeros");
                    self.census();
                });
                return Mapped::Full;
            }
        };
        let offset = shadow.offset_in(start).unwrap_or(0);
        // The offset first: a shader that sees the number sees it too.
        // SAFETY: inside the directory's mapping.
        unsafe {
            entry.add(1).write_volatile(offset as u32);
            entry.write_volatile(n as u32 + 1);
        }
        Mapped::Yes
    }

    /// The numbered copies by kind and size (a log line).
    fn census(&self) {
        let (mut windows, mut buffers, mut bytes) = (0u64, 0u64, 0u64);
        // buffers under 64 KiB, 1 MiB, 16 MiB, and bigger
        let mut sizes = [0u64; 4];
        for c in &self.copies {
            let (_, len) = c.span();
            bytes += len;
            if c.is_window() {
                windows += 1;
            } else {
                buffers += 1;
                sizes[match len {
                    0..0x1_0000 => 0,
                    0x1_0000..0x10_0000 => 1,
                    0x10_0000..0x100_0000 => 2,
                    _ => 3,
                }] += 1;
            }
        }
        // the title's allocations the copies lie in: base, type, bytes
        // (walked to the allocation's end), copies in it, and how many of those
        // are in view memory (the runtime's views of physical pages)
        use windows_sys::Win32::System::Memory as mem;
        let query = |at: u64| {
            // SAFETY: plain data filled in by the query.
            let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: a valid out pointer of the right size.
            let n = unsafe { mem::VirtualQuery(at as *const std::ffi::c_void, &mut info, size_of_val(&info)) };
            (n != 0).then_some(info)
        };
        let mut allocations: std::collections::BTreeMap<u64, (u32, u64, u64, u64)> = Default::default();
        for c in &self.copies {
            let (start, _) = c.span();
            let Some(info) = query(start) else { continue };
            let base = info.AllocationBase as u64;
            let view = crate::inplace::cover(start as usize, c.span().1 as usize) != crate::inplace::Cover::None;
            let e = allocations.entry(base).or_insert_with(|| {
                let mut end = base;
                for _ in 0..65536 {
                    match query(end) {
                        Some(i) if i.AllocationBase as u64 == base && i.RegionSize > 0 => end = i.BaseAddress as u64 + i.RegionSize as u64,
                        _ => break,
                    }
                }
                (info.Type, end - base, 0, 0)
            });
            e.2 += 1;
            e.3 += u64::from(view);
        }
        let mut big: Vec<_> = allocations.iter().collect();
        big.sort_by_key(|(_, a)| std::cmp::Reverse(a.2));
        let big: Vec<String> = big
            .iter()
            .take(12)
            .map(|(b, a)| format!("{b:#x} {} {} MB: {} copies ({} in views)", match a.0 { 0x20000 => "private", 0x40000 => "mapped", 0x1000000 => "image", _ => "?" }, a.1 >> 20, a.2, a.3))
            .collect();
        tracing::info!(
            copies = self.copies.len(),
            windows,
            buffers,
            mb = bytes >> 20,
            buffers_by_size = format_args!("<64K {} <1M {} <16M {} more {}", sizes[0], sizes[1], sizes[2], sizes[3]),
            allocations = allocations.len(),
            biggest = big.join("; "),
            "title memory by address: the numbered copies"
        );
    }

    /// The pages shaders found empty since the last frame.
    fn take_faults(&mut self) {
        let mut pages = Vec::new();
        for i in 1..MEMORY_FAULTS as usize {
            // SAFETY: inside the faults' mapping; the GPU may be writing,
            // a number missed now is written again next frame.
            let at = unsafe { self.faults.1.add(i) };
            // SAFETY: as above.
            let page = unsafe { at.read_volatile() };
            if page != 0 {
                pages.push(page);
                // SAFETY: as above.
                unsafe { at.write_volatile(0) };
            }
        }
        if !pages.is_empty() {
            // Each is an access that read 0 or was dropped.
            static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 50 {
                tracing::warn!(
                    pages = pages.len(),
                    first = format_args!("{:#x}", u64::from(pages[0]) * PAGE),
                    "title memory by address: shaders touched pages that had no copy (those accesses read 0 or were dropped); the copies are made now"
                );
            }
        }
        for page in pages {
            let at = u64::from(page) * PAGE;
            let (base, what) = region(at);
            let known = self.bases.contains(&base);
            let r = self.map(at);
            self.stats.faults[r.index()] += 1;
            if r == Mapped::Yes {
                if known {
                    self.stats.fault_known += 1;
                } else {
                    self.stats.fault_new += 1;
                }
            }
            if r != Mapped::Yes && self.stats.lost.len() < 8 {
                self.stats.lost.push((at, r, what));
            }
        }
    }

    /// The memory line for the frame that ended, then its counts reset:
    /// each of the first 30 frames with any, then every 30th.
    fn line(&mut self) {
        let s = &mut self.stats;
        if s.calls == 0 && s.faults.iter().all(|&f| f == 0) {
            return;
        }
        s.frames += 1;
        if matches!(s.frames, 1 | 10 | 100) || s.frames.is_multiple_of(300) {
            self.census();
        }
        let s = &mut self.stats;
        if s.frames <= 30 || s.frames.is_multiple_of(30) {
            let mut by: Vec<_> = s.by.iter().collect();
            by.sort_by_key(|(_, v)| std::cmp::Reverse((v.1, v.0)));
            let by: Vec<String> = by.iter().take(8).map(|(k, v)| format!("{k} {}/{}", v.0, v.1)).collect();
            let lost: Vec<String> = s.lost.iter().map(|(a, r, w)| format!("{a:#x} {r:?} ({w})")).collect();
            let f = s.faults;
            tracing::info!(
                frame = self.frame,
                calls = s.calls,
                writing = s.writing,
                builder = s.builder,
                numbered = self.copies.len(),
                new = format_args!("view {} constant {} fault {} ({} MB)", s.new[0], s.new[1], s.new[2], s.new_bytes >> 20),
                faults = format_args!(
                    "mapped {} (in allocations with a copy {}, in others {}) past {} not-title {} no-copy {} no-uav {} full {}",
                    f[0], s.fault_known, s.fault_new, f[1], f[2], f[3], f[4], f[5]
                ),
                lost = lost.join(", "),
                refreshed_mb = s.refreshed >> 20,
                written_mb = s.written >> 20,
                pipelines = s.by.len(),
                by = by.join("; "),
                outside_builder = s.others.iter().map(String::as_str).collect::<Vec<_>>().join(" "),
                "title memory by address (by pipeline: calls/copies it numbered)"
            );
        }
        let frames = s.frames;
        *s = Stats { frames, ..Stats::default() };
    }

    /// What a dispatch names: the copy around `address` and the 4 MiB
    /// after it.
    fn name(&mut self, address: u64) {
        self.map(address);
        self.map((address & !(CELL - 1)) + CELL);
    }

    /// Counts the copies numbered since there were `before` as named by
    /// `source` (0 a root view, 1 a root constant, 2 a fault) for `who`.
    fn count_new(&mut self, before: usize, source: usize, who: &str) {
        let made = self.copies.len() - before;
        if made == 0 {
            return;
        }
        let bytes: u64 = self.copies[before..].iter().map(|c| c.span().1).sum();
        self.stats.new[source] += made as u64;
        self.stats.new_bytes += bytes;
        self.stats.by.entry(who.to_owned()).or_default().1 += made as u64;
    }
}

/// Before a draw whose shader reads title memory by address: what its
/// root arguments name gets its copies (`addresses`: its root views;
/// `constants`: its root constants, see the module), every numbered copy
/// has its view in `heap`'s run and is brought up to date when `list` is
/// submitted (and, with `writes`, copied back after). None if the host
/// cannot hold it; the draw is then dropped.
pub(crate) fn ready(
    list: &HostList,
    heap: &HostHeap,
    addresses: &[u64],
    constants: &[u32],
    writes: bool,
    who: (&str, bool),
) -> Option<Ready> {
    let mut guard = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Memory::new();
    }
    let m = guard.as_mut()?;
    let frame = crate::frame::current();
    if m.frame != frame {
        m.line();
        m.frame = frame;
        m.refused.clear();
        let before = m.copies.len();
        m.take_faults();
        m.count_new(before, 2, "(faults)");
    }
    m.stats.calls += 1;
    m.stats.writing += u64::from(writes);
    m.stats.builder += u64::from(who.1);
    m.stats.by.entry(who.0.to_owned()).or_default().0 += 1;
    if !who.1 {
        m.stats.others.insert(who.0.to_owned());
    }
    let numbered = m.copies.len();
    for &address in addresses {
        m.name(address);
    }
    m.count_new(numbered, 0, who.0);
    let named = m.copies.len();
    // A title address in two constants (low dword, then bits 32 to 39), or
    // in one in 256-byte units. A constant that only looks like one names
    // memory nothing reads; one that is not the title's memory is refused.
    for (i, &c) in constants.iter().enumerate() {
        if let Some(&high) = constants.get(i + 1)
            && (1..=0xFF).contains(&high)
            && c >= 0x1_0000
        {
            m.name(u64::from(c) | u64::from(high) << 32);
        }
        if c >= 0x0100_0000 {
            m.name(u64::from(c) << 8);
        }
    }
    m.count_new(named, 1, who.0);
    let key = std::ptr::from_ref(heap) as usize;
    let (base, made) = match m.heaps.get(&key) {
        Some(&run) => run,
        None => {
            // Held for the heap's life: not given back with a list's slots.
            let base = heap.dynamic(copies_max() + 1)?;
            heap.null_raw_uav_at(base);
            (base, 0)
        }
    };
    for (n, shadow) in m.copies.iter().enumerate().skip(made as usize) {
        let (_, len) = shadow.span();
        heap.raw_uav_at(base + 1 + n as u32, &shadow.buffer, 0, len);
    }
    m.heaps.insert(key, (base, m.copies.len() as u32));
    // Once per list (again after a step of it that writes title memory),
    // and for copies numbered since, by any list: the builder alone
    // dispatches hundreds of times a frame.
    let (read, written) = list.memory_range(m.copies.len(), writes);
    for (n, shadow) in m.copies.iter().enumerate().skip(read.min(written)) {
        let (start, len) = shadow.span();
        if n >= read {
            shadow.refresh(list, start, len);
            m.stats.refreshed += len;
        }
        if n >= written {
            // Stores by address are not marked (`victory_shader::emit`).
            shadow.gpu_writes(list, start, len, false);
            m.stats.written += len;
        }
    }
    const KEEP: usize = usize::MAX - 0x6d;
    if list.first_use(KEEP) {
        list.keep(&m.directory.0);
        list.keep(&m.faults.0);
    }
    Some(Ready {
        directory: m.directory.2,
        faults: m.faults.2,
        base,
    })
}
