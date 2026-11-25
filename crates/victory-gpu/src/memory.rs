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
//!   in it; one buffer for all lists. An entry goes from empty to filled,
//!   and back to empty or to another copy only for a page of a view the
//!   runtime maps or unmaps (see below);
//! - per view heap a run of slots with a raw unordered access view of each
//!   numbered copy (slot 0 of the run: a null view, for pages without a
//!   copy);
//! - the **faults**: the page numbers shaders found empty, read back here
//!   once a frame, so the copies exist from the next frame on. A pointer a
//!   shader takes out of memory cannot be known before it runs; the
//!   addresses a dispatch is given as root views are made ready before it;
//! - the **marks**: per directory page, whether a store by address went
//!   there (after the fault notes, `store_marks.rs` in the translator),
//!   read and cleared once a frame ([`Memory::take_marks`]).
//!
//! **Every page ahead** (with the structure builder, [`ahead`]): the title
//! maps its 6 GiB of physical pages once as one view and the same pages
//! again, one or a few at a time, into the heaps it gives the card (some
//! 130,000 views); the builder's pointers lead into those. A page of such a
//! view takes the copy of the long view at the address that shows the same
//! bytes ([`Memory::alias`], `inplace::canonical`); every page of every view
//! gets its entry when the view is mapped (when the next dispatch that
//! reads by address is recorded, and again when its list is submitted:
//! [`Memory::views_changed`]), and every committed window of a private
//! allocation is numbered once one copy lies in it
//! ([`Memory::number_whole`]). So the copies are the long view's (1,559
//! windows, 6.2 GB) and the four private blocks' (1,136 windows, 4.5 GB):
//! run `rtl-b1` (2026-11-25, quarantined) numbered 3,333 copies, 13.8 GB,
//! all in its first world frame, the same memory as the old level of
//! `bvh-m6` but there before the first dispatch, against 2,370 windows of
//! 4 MiB for one 64 KiB page each before. Shaders then found 1 page empty
//! in the first frame, 1 to 5 in four later frames (views mapped after a
//! list was recorded, which the call at submission now covers), and 0 in
//! the others (before: 764-819, then 110-386, then 0-46 a frame). What
//! they still find empty is no title memory: 22-260 pages a frame, of
//! reserved private memory (the title's heaps where no page is mapped) and
//! of the first pages of 4 GiB lines (0x100000000, 0x400000000, ...): read
//! as zeros, as the console's GPU reads a page of a sparse heap that has
//! none (inference).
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
//! Without [`ahead`] what a stage reaches only through pointers it reads
//! out of memory (InitHeaders' table of structure addresses, LoadInstances'
//! instance records) is not made ready unless something else named it:
//! run `bvh-m4` found 819, 386, 77 pages empty in the builder's first three
//! frames with faults, then 0 to 46 a frame, nine in ten in views of
//! physical pages no copy was in yet.
//! shortcut: a root view of a view's page keeps the copy of its own address
//! ([`Memory::map_own`]), which draws bind; the long view's copy of the same
//! bytes learns of what a list wrote there when it is copied back (the
//! guards of both addresses are opened, `watch::writing`), not within the
//! list.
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
//! title memory, and for copies numbered since by any list. A shader that
//! only reads by address declares nothing written (what it writes through
//! root views is declared where those are bound): before that rule a dozen
//! dispatches a frame of programs outside the (quarantined) builder that
//! store only through views declared every copy written, 17-26 GB a frame,
//! and a frame took 4.7-6.2 s, 2.0-2.6 s of it copying back; after it
//! 0.8-1.2 s with 65-75 ms copying back.
//!
//! **What a storing list declares written** (`global_` stores and atomics,
//! `pipeline::stores_by_address`): the pages marked in the last
//! [`MARK_FRAMES`] frames, in runs ([`Memory::declare_marked`]); their bytes
//! are kept before the submission and compared after it. A page marked for
//! the first time was declared by no list: when the marks are read, title
//! memory takes what the copy holds there where the title has not written
//! since ([`Shadow::catch_up`]). After fxceless/victory-fork#346, which marks
//! whole copies and leaves such a first store out (a byte the builder then
//! writes again unchanged was never copied back). In run `rtl-b1` the
//! builder stored to 316 pages in its first frame, 700 and 500 in the next
//! two, then a few dozen a frame of which 0 to 50 new: 1,720 pages (110 MB)
//! after 25 frames. `VICTORY_MEMORY_MARKS=0` declares every copy, as
//! before.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use victory_shader::emit::{MEMORY_FAULTS, MEMORY_MARKS, MEMORY_PAGES};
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
/// Whether every page a shader could reach by address gets its entry
/// before a shader runs: the pages of every view the runtime maps
/// ([`Memory::views_changed`]) and every committed window of a private
/// allocation one copy is in ([`Memory::number_whole`]).
/// `VICTORY_MEMORY_AHEAD=1` on, `=0` off; unset, on with the structure
/// builder (`VICTORY_BVH_BUILDER=1`), whose pointers lead there. Without
/// the builder the programs that read by address are the dozen trace
/// programs of a frame, and a frame of the opening names about 50 windows:
/// the gigabytes of copies this takes are not spent for them.
fn ahead() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match std::env::var("VICTORY_MEMORY_AHEAD").ok().as_deref().map(str::trim) {
        Some("1") => true,
        Some("0") => false,
        _ => std::env::var_os("VICTORY_BVH_BUILDER").is_some_and(|v| v == "1"),
    })
}

/// See [`ahead`].
fn whole_allocations() -> bool {
    ahead()
}

/// Whether a page of a view a longer view shows too takes the long view's
/// copy ([`Memory::alias`]); `VICTORY_MEMORY_ALIAS=0` gives it a copy of
/// its own address, as before.
fn aliases() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MEMORY_ALIAS").is_none_or(|v| v != "0"))
}

/// Views mapped or unmapped since the directory last followed them
/// ([`views_changed`]); `everything` when there were too many to keep.
#[derive(Default)]
struct Changed {
    ranges: Vec<(u64, u64)>,
    everything: bool,
}

static CHANGED: Mutex<Changed> = Mutex::new(Changed { ranges: Vec::new(), everything: false });

/// Set once title memory by address has started with [`ahead`] on.
static WATCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The runtime mapped a view at `[at, at + len)`, or views there went
/// (`inplace`): the directory follows at the next dispatch that reads by
/// address. Cheap until title memory by address has started.
pub(crate) fn views_changed(at: usize, len: usize) {
    if !WATCHING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let mut c = CHANGED.lock().unwrap_or_else(|e| e.into_inner());
    if c.everything {
        return;
    }
    if c.ranges.len() >= 1 << 20 {
        c.ranges = Vec::new();
        c.everything = true;
        return;
    }
    c.ranges.push((at as u64, len as u64));
}

/// Whether a list that can store by address declares written only the pages
/// stores went to lately ([`Memory::declare_marked`]); `VICTORY_MEMORY_MARKS=0`
/// declares every numbered copy written, as before.
fn marks() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MEMORY_MARKS").is_none_or(|v| v != "0"))
}

/// A page stores went to is declared written by the lists of this many
/// frames after its mark was last found set: the structure builder writes
/// the same structures frame after frame, and a mark set by a list still
/// running when the marks are read is found a frame late.
const MARK_FRAMES: u64 = 64;

/// A window of memory outside buffers (`shadow.rs`).
const CELL: u64 = 4 << 20;
/// A directory page.
const PAGE: u64 = 1 << 16;
/// A piece of the page pool read in place ([`Memory::in_place`]): one
/// buffer placed in the section's heap, under the 4 GiB a raw view's byte
/// offset reaches.
const PIECE: u64 = 1 << 30;

struct Memory {
    /// Buffer, its mapping, its GPU address.
    directory: (ID3D12Resource, *mut u32, u64),
    faults: (ID3D12Resource, *mut u32, u64),
    /// Copy `n` is `copies[n - 1]`.
    copies: Vec<Arc<Shadow>>,
    /// The index in `copies` by the copy's own number (`Shadow::id`).
    index: HashMap<u64, usize>,
    /// Pages whose entry is the copy of another address that shows the
    /// same bytes ([`Memory::alias`]).
    aliased: std::collections::HashSet<u32>,
    /// Private allocations (bases) every committed window of which is
    /// numbered ([`Memory::number_whole`]).
    whole: std::collections::HashSet<u64>,
    /// Pages shaders found empty so far, to count those found empty again.
    faulted: std::collections::HashSet<u32>,
    /// Pages stores by address went to, by the frame their mark was last
    /// found set in ([`Memory::take_marks`]).
    stored: HashMap<u32, u64>,
    /// Whether a list since the marks were last read could copy stores by
    /// address back (not the quarantined builder's).
    backing: bool,
    /// Whether the page pool is read in place ([`Memory::in_place`]): on
    /// with `inplace::pool_in_place`, off once the host refused.
    pool: bool,
    /// The pool's pieces by section and number, as the index in `copies`.
    pieces: HashMap<(usize, u64), usize>,
    /// Sections opened as heaps (None: the host refused).
    sections: HashMap<usize, Option<ID3D12Heap>>,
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
    /// The same pages by where they lie: a view, a private allocation
    /// numbered whole, other private memory, anything else; and those a
    /// shader had found empty in an earlier frame already.
    fault_kind: [u64; 4],
    refaults: u64,
    /// Entries sent to a long view's copy, entries taken back from one
    /// (their view went), and copies numbered ahead for pages of views.
    aliased: u64,
    unaliased: u64,
    ahead: u64,
    /// Bytes of copies declared to be brought up to date, and declared
    /// written (compared and copied back).
    refreshed: u64,
    written: u64,
    /// Pages whose marks were found set (stores by address went there),
    /// of them pages never marked before; pages declared written by marks;
    /// bytes put into title memory for stores no list had declared
    /// ([`Memory::take_marks`]).
    marked: u64,
    marked_new: u64,
    declared: u64,
    caught_up: u64,
    /// Marked pages read in place whose copies were told.
    told: u64,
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
            faults: make(u64::from(MEMORY_FAULTS + MEMORY_MARKS), "faults and marks")?,
            copies: Vec::new(),
            index: HashMap::new(),
            aliased: Default::default(),
            whole: Default::default(),
            faulted: Default::default(),
            stored: HashMap::new(),
            backing: false,
            pool: crate::inplace::pool_in_place(),
            pieces: HashMap::new(),
            sections: HashMap::new(),
            heaps: HashMap::new(),
            frame: u64::MAX,
            refused: Default::default(),
            stats: Stats::default(),
            bases: Default::default(),
        })
    }

    /// The directory entry of `page` (below [`MEMORY_PAGES`] - 1): the
    /// copy's number (0: none) and the page's offset in it.
    fn entry(&self, page: u64) -> (u32, u32) {
        debug_assert!(page < u64::from(MEMORY_PAGES) - 1);
        // SAFETY: inside the directory's mapping.
        unsafe {
            let at = self.directory.1.add(page as usize * 2);
            (at.read_volatile(), at.add(1).read_volatile())
        }
    }

    /// Sets the entry of `page`; number 0 empties it. A shader that reads
    /// the entry while it changes finds the old copy, no copy, or the new
    /// one: the number is cleared first and written last.
    fn set_entry(&mut self, page: u64, (copy, offset): (u32, u32)) {
        debug_assert!(page < u64::from(MEMORY_PAGES) - 1);
        // SAFETY: inside the directory's mapping.
        unsafe {
            let at = self.directory.1.add(page as usize * 2);
            at.write_volatile(0);
            if copy != 0 {
                at.add(1).write_volatile(offset);
                at.write_volatile(copy);
            }
        }
    }

    /// Gives the page of `address` its copy, if it has none and the memory
    /// is the title's: a page of a view that a longer view shows too is
    /// given the long view's copy ([`Memory::alias`]), other memory a copy
    /// of its own.
    fn map(&mut self, address: u64) -> Mapped {
        let page = address / PAGE;
        // The last entry stays empty: addresses past the directory read it.
        if page >= u64::from(MEMORY_PAGES) - 1 {
            return Mapped::Past;
        }
        if self.entry(page).0 != 0 {
            return Mapped::Yes;
        }
        match self.alias(page) {
            Some(mapped) => mapped,
            None => self.own(address),
        }
    }

    /// As [`Memory::map`], but the page gets the copy of its own address
    /// even where it is a view a longer view shows too: for a root view,
    /// which draws bind to that copy (`draw.rs`), so that what a dispatch
    /// writes through the view and reads by address is one copy within a
    /// list.
    fn map_own(&mut self, address: u64) -> Mapped {
        let page = address / PAGE;
        if page >= u64::from(MEMORY_PAGES) - 1 {
            return Mapped::Past;
        }
        if self.aliased.remove(&(page as u32)) {
            self.set_entry(page, (0, 0));
        }
        if self.entry(page).0 != 0 {
            return Mapped::Yes;
        }
        self.own(address)
    }

    /// For a page of a view: the entry of the same bytes' address in the
    /// longest view that shows them (`inplace::canonical`), that address
    /// given its copy first. None if the page is no view, or is that
    /// address itself.
    ///
    /// The title maps its physical pages once as one view of 6 GiB and
    /// again, a page or a few at a time, into the heaps it gives the card
    /// (some 130,000 views): the structure builder's pointers lead into
    /// those. Each such page given a copy of its own was a 4 MiB window
    /// for one 64 KiB page: in run `bvh-m6` 2,370 of the 3,742 numbered
    /// copies (9.3 of 15.4 GB) were windows over views of one page or a
    /// few, and nine in ten of the pages shaders found empty lay in such
    /// views. Through the long view the copies are those of the 6 GiB
    /// view at most, and every page of every view can have its entry
    /// before any shader runs ([`Memory::views_changed`]).
    /// shortcut: an access that crosses the end of its 64 KiB page reads on
    /// in the long view's copy, which shows the next page of the section,
    /// not necessarily the next page of the view.
    fn alias(&mut self, page: u64) -> Option<Mapped> {
        if !aliases() {
            return None;
        }
        let at = page * PAGE;
        if let Some(entry) = self.in_place(at, true) {
            self.set_entry(page, entry);
            self.aliased.insert(page as u32);
            self.stats.aliased += 1;
            return Some(Mapped::Yes);
        }
        let canonical = crate::inplace::canonical(at as usize)? as u64;
        if canonical == at || !canonical.is_multiple_of(PAGE) {
            return None;
        }
        let to = canonical / PAGE;
        if to >= u64::from(MEMORY_PAGES) - 1 {
            return Some(Mapped::Past);
        }
        if self.entry(to).0 == 0 {
            let mapped = self.own(canonical);
            if mapped != Mapped::Yes {
                return Some(mapped);
            }
        }
        let entry = self.entry(to);
        self.set_entry(page, entry);
        self.aliased.insert(page as u32);
        self.stats.aliased += 1;
        Some(Mapped::Yes)
    }

    /// With the page pool in place (`inplace::pool_in_place`): the entry of
    /// the page of a view at `at` (page-aligned) in the piece of its section
    /// that holds it ([`PIECE`] bytes from a multiple of [`PIECE`] on, a
    /// buffer placed in the section opened as a heap), the piece made first
    /// if `making`. None for other memory, or if the host refuses (then the
    /// pool is copied as without, from the next page on).
    ///
    /// In place a shader reads what the title wrote last, through any view,
    /// with nothing brought up to date before a list, and the copies of the
    /// long view (6.2 GB, 1,559 windows in run `rtl-b1`, and 0.9-1.6 s of
    /// copies a frame there) are not made. What it stores lands in title
    /// memory; the host's copies of the same bytes learn of it from the
    /// marks ([`Memory::take_marks`]).
    /// shortcut: they learn of it when the marks are read, once a frame: a
    /// list of the same frame that reads such bytes through a copy (a root
    /// view at a view's address, a draw) may read them as they were.
    fn in_place(&mut self, at: u64, making: bool) -> Option<(u32, u32)> {
        if !self.pool {
            return None;
        }
        let (section, offset, bytes, committed) = crate::inplace::shown_at(at as usize)?;
        if !committed || !offset.is_multiple_of(PAGE) {
            return None;
        }
        let k = offset / PIECE;
        let n = match self.pieces.get(&(section, k)) {
            Some(&n) => n,
            None if making => self.piece(section, bytes, k)?,
            None => return None,
        };
        Some((n as u32 + 1, (offset % PIECE) as u32))
    }

    /// Piece `k` of `section` (`bytes` long) numbered: the section opened
    /// as a heap once, a buffer placed over the piece's bytes.
    fn piece(&mut self, section: usize, bytes: u64, k: u64) -> Option<usize> {
        if self.copies.len() >= copies_max() as usize || k * PIECE >= bytes {
            return None;
        }
        let host = crate::host::host()?;
        let heap = match self.sections.get(&section) {
            Some(heap) => heap.clone(),
            None => {
                let heap = crate::inplace::open(&host.device, crate::inplace::From::Section(section));
                match &heap {
                    Ok(_) => tracing::info!(section = format_args!("{section:#x}"), mb = bytes >> 20, "title memory by address: the page pool's section is opened as a heap; shaders read it in place"),
                    Err(e) => tracing::warn!(section = format_args!("{section:#x}"), error = %e, "title memory by address: the page pool's section cannot be opened as a heap; it is copied"),
                }
                let heap = heap.ok();
                self.sections.insert(section, heap.clone());
                heap
            }
        };
        let Some(heap) = heap else {
            self.pool = false;
            return None;
        };
        let len = PIECE.min(bytes - k * PIECE);
        let buffer = match crate::inplace::place(&host.device, &heap, k * PIECE, len) {
            Ok(buffer) => buffer,
            Err(e) => {
                tracing::warn!(error = %e, k, "title memory by address: no buffer placed over a piece of the page pool; it is copied");
                self.pool = false;
                return None;
            }
        };
        let shadow = crate::shadow::section_piece(buffer, heap, k * PIECE, len);
        let n = self.copies.len();
        self.index.insert(shadow.id(), n);
        self.copies.push(shadow);
        self.pieces.insert((section, k), n);
        Some(n)
    }

    /// The runtime mapped or unmapped views since the last call
    /// ([`views_changed`]): their pages' entries follow. A page an entry
    /// sent to a long view's copy no longer is that; a page of a view is
    /// given its entry now, before a shader reaches it by a pointer. A
    /// page with a copy of its own keeps it (the copy learns of the new
    /// contents as every copy does, `watch.rs`).
    /// shortcut: the directory changes when the next dispatch that reads by
    /// address is recorded, not in order with the card's work: a list still
    /// running may meet the new entry (the console's GPU would meet the new
    /// mapping too).
    ///
    /// `numbering` when a dispatch is recorded: a copy is numbered where a
    /// page needs one. Without, when a list is submitted ([`ready`] leaves
    /// the call with the list): the runtime maps pages between a list's
    /// recording and its submission (its page-mapping copies run with the
    /// queue), and the long view's copies are numbered already, so the page
    /// takes the entry then; one that would need a new copy waits for the
    /// next dispatch recorded. Without that second call a few pages a frame
    /// read zeros in their first frame (run `rtl-b1`: 1 to 5 in some frames).
    fn views_changed(&mut self, numbering: bool) {
        let changed = std::mem::take(&mut *CHANGED.lock().unwrap_or_else(|e| e.into_inner()));
        let mut ranges = changed.ranges;
        if changed.everything {
            let aliased: Vec<u32> = self.aliased.iter().copied().collect();
            ranges = aliased.into_iter().map(|p| (u64::from(p) * PAGE, PAGE)).collect();
            ranges.extend(crate::inplace::all_views().into_iter().map(|(at, len)| (at as u64, len as u64)));
        }
        let last = u64::from(MEMORY_PAGES) - 1;
        let mut later = Vec::new();
        for (at, len) in ranges {
            for page in at / PAGE..(at + len).div_ceil(PAGE).min(last) {
                if self.aliased.remove(&(page as u32)) {
                    self.set_entry(page, (0, 0));
                    self.stats.unaliased += 1;
                } else if self.entry(page).0 != 0 {
                    continue;
                }
                let Some(canonical) = crate::inplace::canonical((page * PAGE) as usize) else {
                    continue;
                };
                if !numbering {
                    if self.pool {
                        match self.in_place(page * PAGE, false) {
                            Some(entry) => {
                                self.set_entry(page, entry);
                                self.aliased.insert(page as u32);
                                self.stats.aliased += 1;
                            }
                            None => later.push((page * PAGE, PAGE)),
                        }
                        continue;
                    }
                    let to = canonical as u64 / PAGE;
                    if canonical as u64 != page * PAGE && to < last && self.entry(to).0 != 0 {
                        self.alias(page);
                    } else {
                        later.push((page * PAGE, PAGE));
                    }
                    continue;
                }
                if self.alias(page).is_none() {
                    // The long view's own pages, and pages shown only once.
                    let before = self.copies.len();
                    self.own(page * PAGE);
                    self.stats.ahead += (self.copies.len() - before) as u64;
                }
            }
        }
        if !later.is_empty() {
            let mut c = CHANGED.lock().unwrap_or_else(|e| e.into_inner());
            if !c.everything {
                c.ranges.extend(later);
            }
        }
    }

    /// Every window of the private allocation at `base` that is committed
    /// gets its copy: a pointer the structure builder reads out of memory
    /// leads anywhere in the blocks the title gives the card (four of 0.6
    /// to 2.2 GB in the runs of `bvh-m6`), and a page met first through such
    /// a pointer read zeros.
    fn number_whole(&mut self, base: u64) {
        use windows_sys::Win32::System::Memory as mem;
        if !self.whole.insert(base) {
            return;
        }
        let last = u64::from(MEMORY_PAGES) - 1;
        let mut at = base;
        loop {
            // SAFETY: plain data filled in by the query.
            let mut info: mem::MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: a valid out pointer of the right size.
            let n = unsafe { mem::VirtualQuery(at as *const std::ffi::c_void, &mut info, size_of_val(&info)) };
            if n == 0 || info.AllocationBase as u64 != base || info.RegionSize == 0 {
                break;
            }
            let (from, to) = (info.BaseAddress as u64, info.BaseAddress as u64 + info.RegionSize as u64);
            if info.State == mem::MEM_COMMIT && info.Type == mem::MEM_PRIVATE {
                for page in from.div_ceil(PAGE)..(to / PAGE).min(last) {
                    if self.copies.len() >= copies_max() as usize {
                        return;
                    }
                    if self.entry(page).0 == 0 {
                        self.own(page * PAGE);
                    }
                }
            }
            at = to;
        }
    }

    /// Gives the page of `address` a copy of its own address.
    fn own(&mut self, address: u64) -> Mapped {
        let page = address / PAGE;
        if page >= u64::from(MEMORY_PAGES) - 1 {
            return Mapped::Past;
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
        let n = match self.index.get(&shadow.id()) {
            Some(&n) => n,
            None if self.copies.len() < copies_max() as usize => {
                self.index.insert(shadow.id(), self.copies.len());
                self.copies.push(shadow.clone());
                let (base, what) = region(shadow.span().0);
                self.bases.insert(base);
                let n = self.copies.len() - 1;
                // Every page the copy holds whole, not only the one asked
                // for: a structure is more than 64 KiB. Pages sent to a
                // long view's copy come here: this copy is what a root view
                // there binds.
                // shortcut: a page of a title buffer inside this one that
                // has a copy of its own is given this copy too.
                let (first, len) = shadow.span();
                let mut at = first.next_multiple_of(PAGE);
                while at + PAGE <= first + len && at / PAGE < u64::from(MEMORY_PAGES) - 1 {
                    let other = at / PAGE;
                    if self.entry(other).0 == 0 || self.aliased.remove(&(other as u32)) {
                        self.set_entry(other, (n as u32 + 1, (at - first) as u32));
                    }
                    at += PAGE;
                }
                if what == "committed private" && whole_allocations() {
                    self.number_whole(base);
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
        self.aliased.remove(&(page as u32));
        self.set_entry(page, (n as u32 + 1, offset as u32));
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

    /// The copy behind directory page `page` and the title address of the
    /// page's first byte in it (for a page sent to a long view's copy, the
    /// address there).
    fn behind(&self, page: u64) -> Option<(&Arc<Shadow>, u64)> {
        let (copy, offset) = self.entry(page);
        let shadow = self.copies.get((copy as usize).checked_sub(1)?)?;
        Some((shadow, shadow.span().0 + u64::from(offset)))
    }

    /// The pages stores by address went to since the marks were last read
    /// (`store_marks.rs` in the translator): noted with `frame`. A page met
    /// for the first time was declared written by no list: if a list that
    /// copies back ran, what it stored there is put into title memory now
    /// ([`Shadow::catch_up`]).
    fn take_marks(&mut self, frame: u64) {
        let first = MEMORY_FAULTS as usize;
        let mut found = Vec::new();
        // Two marks at a time: nearly all are zero.
        // SAFETY: inside the mapping (both counts are even); the GPU may be
        // writing, a mark set after this read is found the next frame.
        let pairs = unsafe { self.faults.1.add(first).cast::<u64>() };
        for i in 0..MEMORY_MARKS as usize / 2 {
            // SAFETY: as above.
            let at = unsafe { pairs.add(i) };
            // SAFETY: as above.
            let two = unsafe { at.read_volatile() };
            if two == 0 {
                continue;
            }
            // SAFETY: as above.
            unsafe { at.write_volatile(0) };
            for k in 0..2 {
                if two >> (32 * k) & 0xFFFF_FFFF != 0 {
                    found.push((2 * i + k) as u32);
                }
            }
        }
        for page in found {
            self.stats.marked += 1;
            // Stored in place: the copies of those bytes are told, as of a
            // write of ours into title memory (the guards of every address
            // that shows them are opened, `watch::writing`).
            if let Some((shadow, _)) = self.behind(u64::from(page))
                && shadow.in_place()
            {
                crate::watch::writing((u64::from(page) * PAGE) as usize, PAGE as usize);
                self.stats.told += 1;
            }
            if self.stored.insert(page, frame).is_some() {
                continue;
            }
            self.stats.marked_new += 1;
            if self.backing
                && let Some((shadow, at)) = self.behind(u64::from(page))
            {
                self.stats.caught_up += shadow.catch_up(at as usize, PAGE as usize) as u64;
            }
        }
        self.backing = false;
    }

    /// For a list that copies stores by address back: the pages stores
    /// went to in the last [`MARK_FRAMES`] frames are declared written, in
    /// runs of pages that follow each other in one copy.
    fn declare_marked(&mut self, list: &HostList, frame: u64) {
        let mut runs: HashMap<u64, Vec<u64>> = HashMap::new();
        let mut copies: HashMap<u64, Arc<Shadow>> = HashMap::new();
        for (&page, &when) in &self.stored {
            if frame.saturating_sub(when) > MARK_FRAMES {
                continue;
            }
            if let Some((shadow, at)) = self.behind(u64::from(page)) {
                runs.entry(shadow.id()).or_default().push(at);
                copies.entry(shadow.id()).or_insert_with(|| shadow.clone());
            }
        }
        for (id, starts) in runs {
            let shadow = &copies[&id];
            for (start, len) in page_runs(starts) {
                shadow.gpu_writes(list, start, len);
                self.stats.declared += len / PAGE;
                self.stats.written += len;
            }
        }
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
            let kind = if crate::inplace::canonical(at as usize).is_some() {
                0
            } else if self.whole.contains(&base) {
                1
            } else if what == "committed private" {
                2
            } else {
                3
            };
            let r = self.map(at);
            self.stats.faults[r.index()] += 1;
            if r == Mapped::Yes {
                if known {
                    self.stats.fault_known += 1;
                } else {
                    self.stats.fault_new += 1;
                }
                self.stats.fault_kind[kind] += 1;
                if !self.faulted.insert(page) {
                    self.stats.refaults += 1;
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
                    "mapped {} (in allocations with a copy {}, in others {}; in views {}, in private allocations numbered whole {}, other private {}, other {}; found empty before {}) past {} not-title {} no-copy {} no-uav {} full {}",
                    f[0], s.fault_known, s.fault_new, s.fault_kind[0], s.fault_kind[1], s.fault_kind[2], s.fault_kind[3], s.refaults, f[1], f[2], f[3], f[4], f[5]
                ),
                views = format_args!(
                    "{} pages through a long view's copy ({} sent there this frame, {} taken back), {} copies numbered ahead for views",
                    self.aliased.len(), s.aliased, s.unaliased, s.ahead
                ),
                whole = self.whole.len(),
                pool_pieces = self.pieces.len(),
                marks = format_args!(
                    "{} pages stored to ({} for the first time), {} pages known, {} declared written, {} bytes of undeclared stores put into title memory, {} stored in place and told",
                    s.marked, s.marked_new, self.stored.len(), s.declared, s.caught_up, s.told
                ),
                copies_mb = self.copies.iter().map(|c| c.span().1).sum::<u64>() >> 20,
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
    /// after it; `own` for a root view ([`Memory::map_own`]).
    fn name(&mut self, address: u64, own: bool) {
        for at in [address, (address & !(CELL - 1)) + CELL] {
            if own {
                self.map_own(at);
            } else {
                self.map(at);
            }
        }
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

/// Pages (their first bytes' addresses, in any order, repeats allowed) as
/// runs of pages that follow each other: (first byte, bytes).
fn page_runs(mut starts: Vec<u64>) -> Vec<(u64, u64)> {
    starts.sort_unstable();
    starts.dedup();
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for at in starts {
        match runs.last_mut() {
            Some(run) if run.0 + run.1 == at => run.1 += PAGE,
            _ => runs.push((at, PAGE)),
        }
    }
    runs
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
    if ahead() && !WATCHING.swap(true, std::sync::atomic::Ordering::Relaxed) {
        // Every view mapped so far, then each as it is mapped.
        let views = crate::inplace::all_views();
        tracing::info!(views = views.len(), "title memory by address: every page of every view gets its entry ahead");
        CHANGED.lock().unwrap_or_else(|e| e.into_inner()).ranges.extend(views.into_iter().map(|(at, len)| (at as u64, len as u64)));
    }
    let frame = crate::frame::current();
    if m.frame != frame {
        m.line();
        m.frame = frame;
        m.refused.clear();
        let before = m.copies.len();
        m.take_faults();
        m.count_new(before, 2, "(faults)");
        m.take_marks(frame);
    }
    if WATCHING.load(std::sync::atomic::Ordering::Relaxed) {
        let before = m.copies.len();
        m.views_changed(true);
        m.count_new(before, 2, "(views)");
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
        m.name(address, true);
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
            m.name(u64::from(c) | u64::from(high) << 32, false);
        }
        if c >= 0x0100_0000 {
            m.name(u64::from(c) << 8, false);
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
    // With marks a list declares written the pages stores went to lately
    // (below), not every copy.
    let (read, written) = list.memory_range(m.copies.len(), writes && !marks());
    for (n, shadow) in m.copies.iter().enumerate().skip(read.min(written)) {
        let (start, len) = shadow.span();
        if n >= read && !shadow.in_place() {
            shadow.refresh(list, start, len);
            m.stats.refreshed += len;
        }
        if n >= written {
            shadow.gpu_writes(list, start, len);
            m.stats.written += len;
        }
    }
    m.backing |= writes;
    const MARKED: usize = usize::MAX - 0x6e;
    if writes && marks() && list.first_use(MARKED) {
        m.declare_marked(list, frame);
    }
    const KEEP: usize = usize::MAX - 0x6d;
    if list.first_use(KEEP) {
        list.keep(&m.directory.0);
        list.keep(&m.faults.0);
        if WATCHING.load(std::sync::atomic::Ordering::Relaxed) {
            list.defer_host(|| {
                if let Some(m) = MEMORY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    m.views_changed(false);
                }
            });
        }
    }
    Some(Ready {
        directory: m.directory.2,
        faults: m.faults.2,
        base,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Marked pages are declared written in runs: pages that follow each
    /// other in a copy are one range, a gap starts another, a page met
    /// twice (two addresses sent to one long view's copy) counts once.
    #[test]
    fn marked_pages_are_declared_in_runs() {
        let at = 0xe1c8_0000u64;
        let pages = vec![at + 3 * PAGE, at, at + PAGE, at + 7 * PAGE, at + PAGE, at + 2 * PAGE, at + 8 * PAGE];
        assert_eq!(page_runs(pages), [(at, 4 * PAGE), (at + 7 * PAGE, 2 * PAGE)]);
        assert_eq!(page_runs(Vec::new()), []);
    }
}
