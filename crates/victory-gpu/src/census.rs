//! Diagnostics (`VICTORY_BACK_CENSUS`, off by default; diagnostics
//! builds): how much of what we copy back from the card into title memory
//! the title never reads. `=1` counts (points 1, 2 and 4 below) and
//! changes no protection; `=2` adds the trap (point 3).
//!
//! Copying back ("copying back" on the frame line: some 44 ms and 35-45 MB
//! a frame in the open world, plus the linear textures of `crate::back`)
//! puts what shaders wrote into title memory, because on the console the
//! CPU could read it there. A census of the fork we are based on
//! (fxceless/victory-fork pull request 868) reports that nearly all of
//! those bytes land in memory the title reserved write-combining, memory a
//! console title writes for the GPU and does not read back. This module
//! measures the same in our tree, and what that proxy stands for: whether
//! the title's CPU reads what we brought back. Four things, per frame on a
//! line of their own after the frame-rate line, and since the start in a
//! summary every 30 lines (the run is stopped by force, so there is no
//! exit; the last summary is the run's):
//!
//! 1. **Bytes put back by class** ([`Class`]): the destination memory as
//!    the title asked for it ([`Mem`]: the protection it gave
//!    `XMemVirtualAlloc`, which `victory-hle` drops on the host and records
//!    here, [`title_memory_allocated`]; for memory of D3D12 heaps and
//!    committed resources, their heap properties, [`heap_memory`]); the
//!    view kind ([`View`]: the 6 GiB view of every physical page, the small
//!    views, private memory); and the copy the bytes come from ([`Src`]).
//! 2. **Bytes that changed nothing**: the merges write whole 64-byte blocks
//!    where a byte of them changed (`crate::shadow::put_runs`); of the
//!    bytes written, those that differ from what title memory held.
//! 3. **Whether the title's CPU reads them**: a sampled read trap. After a
//!    copy-back writes a 64 KiB block, with probability 1 in
//!    `VICTORY_BACK_CENSUS_N` (8) the block, and every other address that
//!    shows the same physical pages (`crate::inplace::aliases`), is made
//!    inaccessible (`Trap::arm`), while fewer than
//!    `VICTORY_BACK_CENSUS_MOST` (1,024) are. The first access by title
//!    code is noted: read or write, the presents since our last copy-back
//!    into the block, the code (module and offset). A read ends the
//!    sample. A write is followed, the access let through under a single
//!    step and the block made inaccessible again, up to 16 writes, so that
//!    a read after it is seen ("written, then read"; else "written only").
//!    A sample lives through our own later copy-backs into the block
//!    (counted, and their bytes added to its weight): the first version
//!    ended it there, and as we write most blocks every frame no sample
//!    lived past one (run speed-s2-census: 2 samples counted in 920
//!    presents). It ends untouched after 64 presents ("untouched for 64
//!    presents", with how often we wrote it again meanwhile); when the
//!    runtime remaps or frees the memory ("gone"); when a system call is
//!    handed it ("by a system call", below); and when our own code touches
//!    it first ("our code", kept out of the shares).
//! 4. **The echo**: of what the refreshes copy from title memory into our
//!    copies (`crate::shadow::Shadow::copy`, which for a copy in the card's
//!    memory goes up to the card next), the bytes we put back ourselves and
//!    that are unchanged since (a hash per run written, kept at the address
//!    written and at every other address that shows its pages, compared
//!    with the copy's bytes after the refresh; [`refreshed`]).
//!
//! The summary also lists the ten destination ranges (the copy's title
//! range) that take the most bytes a frame, with their class and read
//! share, and the title code that read what we put back.
//!
//! **Keeping our own accesses out.** Our copies read and write title memory
//! through the kernel (`crate::host`'s `read` and `write_mapped`), which
//! does not fault on an inaccessible page but fails: every such call that
//! meets an armed block runs inside [`around`], which gives the blocks
//! their protection back for the call, with this module's lock held, and
//! makes them inaccessible again after it. A title thread that touches the
//! block meanwhile is not seen (the lock is held only for the copy); one
//! that faulted before is let through. So a refresh of ours is never taken
//! for the title's read: it does not fault at all. A fault is the title's
//! when the first frame up the faulting thread's stack (unwound from the
//! fault's context) that is in the title's images or in our executable is
//! in the title's (a `memcpy` of the system's called by the title is the
//! title's); one in our executable is "our code" (our in-place reads:
//! texture refreshes and their hashes): the sample ends, opened, and is
//! counted apart, with the code's offsets in the summary. A stack with
//! neither (a thread of the system's) counts as the title's, named by its
//! first module. Our own copies of read-backs in place hold the samples
//! they write open meanwhile ([`ours`]).
//! shortcut: a system API of ours that the title calls (`victory-hle`) and
//! that reads its buffer in place counts as our code too; its offsets say.
//!
//! **Never armed for a system call.** The kernel fails on an inaccessible
//! page where code would fault, so a page a system call is handed must not
//! be armed: the runtime tells before the kernel writes title memory and
//! after DirectStorage wrote pages (`crate::watch::writing`, as
//! `kernel_will_write`), which ends the samples there first ([`system`]),
//! and before it remaps or frees memory ([`gone`]). The guards of view
//! memory (`crate::watch`) change protections through [`protect`], which
//! leaves an armed block inaccessible and changes what it gets back. Off
//! with title memory in place (`VICTORY_INPLACE`, the pool in place: the
//! card would read inaccessible pages) and with `VICTORY_READ_TRAP` (both
//! single-step).
//! shortcut: a kernel read of title memory the runtime does not tell (a
//! file written from a buffer the card wrote) would fail while armed;
//! none is known.
//!
//! **No fault may be lost.** The trap's handler ([`on_fault`]) and the
//! guards' (`crate::watch`) take faults on the same pages, and other
//! threads arm, open and close blocks while a fault is looked at, so the
//! lists and the page's protection disagree for moments. Run
//! `speed-s2-census` (the first version) lost the title 56 s in to two
//! write faults both handlers passed on; the stress tests on plain and on
//! guarded pages reproduced it (4 runs of the census's tests in 30) and
//! pass since (0 in 150, and 0 in 50 beside the guards' own tests).
//! The rules now: the trap counts as live before its first block is made
//! inaccessible, and a fault looks at the lists under the lock that arming
//! holds; the guards' protection changes are made under
//! the trap's lock; a fault on a block armed now is the trap's; one the
//! page's protection allows now runs again; one on a block the trap armed
//! or let go of lately runs again too (a write to a read-only block there
//! is a guard's, which the trap's handler takes itself through
//! `crate::watch::guard_write`), a million times in a second at most; the
//! guards' handler gives a fault on an armed block to the trap's and goes
//! on with its own part if that one passes; and a block several threads
//! hold open (steps over writes, our copies) is counted, so only the last
//! makes it inaccessible again.
//!
//! **Cost**: the bytes written are compared once more and hashed, the
//! refreshed bytes of blocks we wrote hashed; a sample costs one change of
//! protection per address that shows it and one fault. The frame line says
//! the time taken by this module on every thread.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};

use windows_sys::Win32::System::Memory::{PAGE_GUARD, PAGE_NOACCESS, VirtualProtect};

/// The unit armed and counted: 64 KiB, the console's page and the guards'.
const BLOCK: usize = crate::watch::PAGE;
/// The most presents a sample waits for an access.
const LONGEST: u64 = 64;
/// Writes followed after a first write, looking for a read.
const WRITES_FOLLOWED: u32 = 16;
/// The read shares asked for: read by this many presents after the
/// copy-back.
const BY: [u64; 4] = [1, 4, 16, 64];
/// A view this long or longer is the view of every physical page.
const LONG_VIEW: usize = 1 << 30;
/// Frame lines between two summaries.
const SUMMARY_EVERY: u64 = 30;
/// Echo records kept per block.
const RECORDS: usize = 32;

/// Whether the census is on (`VICTORY_BACK_CENSUS=1`: the counts; `=2`
/// the counts and the trap).
pub(crate) fn on() -> bool {
    level() > 0
}

/// Whether the trap is on too (`VICTORY_BACK_CENSUS=2`), and allowed.
fn trap_on() -> bool {
    level() > 1
}

/// `VICTORY_BACK_CENSUS`: 0 off, 1 the counts (classes, changed bytes,
/// the echo), 2 the counts and the trap. The trap is refused (level 1)
/// with title memory in place and with `VICTORY_READ_TRAP`.
fn level() -> u8 {
    static LEVEL: OnceLock<u8> = OnceLock::new();
    *LEVEL.get_or_init(|| {
        let asked = match std::env::var("VICTORY_BACK_CENSUS").as_deref().map(str::trim) {
            Ok("1") => 1,
            Ok("2") => 2,
            _ => return 0,
        };
        let refused = if crate::inplace::level() > 0 || crate::inplace::pool_in_place() {
            Some("title memory in place (the card would read pages made inaccessible)")
        } else if crate::readtrap::on() {
            Some("VICTORY_READ_TRAP (both trap pages with single steps)")
        } else {
            None
        };
        let level = match refused {
            Some(why) if asked > 1 => {
                tracing::warn!("the census of what is copied back counts, but sets no trap: {why}");
                1
            }
            _ => asked,
        };
        tracing::info!(
            level,
            one_in = one_in(),
            most = most(),
            "the census of what is copied back is on (VICTORY_BACK_CENSUS: 1 the counts, 2 with the trap): a line after each \
             frame line, a summary every {SUMMARY_EVERY}"
        );
        level
    })
}

/// A block written back is sampled with probability 1 in this
/// (`VICTORY_BACK_CENSUS_N`, 8).
fn one_in() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| env_number("VICTORY_BACK_CENSUS_N", 8).max(1))
}

/// The most samples armed at a time (`VICTORY_BACK_CENSUS_MOST`, 1,024).
fn most() -> usize {
    static MOST: OnceLock<usize> = OnceLock::new();
    *MOST.get_or_init(|| env_number("VICTORY_BACK_CENSUS_MOST", 1024) as usize)
}

fn env_number(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Time this module took, on every thread, since the last line.
static COST_US: AtomicU64 = AtomicU64::new(0);

/// Adds the time since its start to [`COST_US`] when dropped.
struct Cost(std::time::Instant);

impl Cost {
    fn start() -> Cost {
        Cost(std::time::Instant::now())
    }
}

impl Drop for Cost {
    fn drop(&mut self) {
        COST_US.fetch_add(self.0.elapsed().as_micros() as u64, Relaxed);
    }
}

// ---- Classes ------------------------------------------------------------

/// The copy the bytes put back come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Src {
    /// A title buffer's copy in the PC's memory.
    Buffer,
    /// A title buffer's copy in the card's memory (`VICTORY_CARD_BUFFERS`).
    Card,
    /// A window of title memory outside buffers (memory by address, root
    /// views past a buffer).
    Window,
    /// A texture's read-back (the linear textures of `crate::back`, the
    /// title's own read-backs).
    Texture,
    /// Title memory by address caught up (`Shadow::catch_up`).
    CatchUp,
}

impl Src {
    const ALL: [Src; 5] = [Src::Buffer, Src::Card, Src::Window, Src::Texture, Src::CatchUp];
    fn name(self) -> &'static str {
        match self {
            Src::Buffer => "buffer copies in the PC's memory",
            Src::Card => "buffer copies in the card's memory",
            Src::Window => "windows outside buffers",
            Src::Texture => "texture read-backs",
            Src::CatchUp => "memory by address caught up",
        }
    }
    fn short(self) -> &'static str {
        match self {
            Src::Buffer => "buffer",
            Src::Card => "card buffer",
            Src::Window => "window",
            Src::Texture => "texture",
            Src::CatchUp => "catch-up",
        }
    }
}

/// The destination memory, as the title asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Mem {
    /// `XMemVirtualAlloc` with `PAGE_WRITECOMBINE` (0x400), or a heap whose
    /// CPU pages are write-combined (upload heaps).
    WriteCombine,
    /// `PAGE_NOCACHE` (0x200).
    Uncached,
    /// Neither (cached), or a read-back heap.
    Cached,
    /// A D3D12 default heap (the console's GPU memory; its CPU pages are
    /// the runtime's choice).
    DefaultHeap,
    /// No allocation recorded there.
    Unknown,
}

impl Mem {
    const ALL: [Mem; 5] = [Mem::WriteCombine, Mem::Uncached, Mem::Cached, Mem::DefaultHeap, Mem::Unknown];
    fn name(self) -> &'static str {
        match self {
            Mem::WriteCombine => "write-combine",
            Mem::Uncached => "uncached",
            Mem::Cached => "cached",
            Mem::DefaultHeap => "default heap",
            Mem::Unknown => "not recorded",
        }
    }
}

/// What the destination address is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum View {
    /// The view of all physical pages (1 GiB or more).
    Long,
    /// Another view of physical pages.
    Small,
    /// Memory of an `XMemVirtualAlloc` that is no view.
    Private,
    /// Anything else (our allocator's memory for heaps and resources).
    Other,
}

impl View {
    const ALL: [View; 4] = [View::Long, View::Small, View::Private, View::Other];
    fn name(self) -> &'static str {
        match self {
            View::Long => "long view",
            View::Small => "small views",
            View::Private => "private memory",
            View::Other => "other",
        }
    }
}

/// The class bytes put back are counted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Class {
    pub(crate) src: Src,
    pub(crate) mem: Mem,
    pub(crate) view: View,
}

impl Class {
    fn name(&self) -> String {
        format!("{} / {} / {}", self.src.short(), self.mem.name(), self.view.name())
    }
}

/// What the title asked for when it made memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// `XMemVirtualAlloc`: protection, allocation kind, XMem flags.
    Xmem { protect: u32, kind: u32, flags: u64 },
    /// A heap or committed resource: heap type, CPU page property.
    Heap { kind: u32, cpu_pages: u32 },
}

/// Recorded memory by start: end, origin. XMem allocations and D3D12
/// memory apart: the second lies in the first (the title's allocator).
struct Regions {
    xmem: BTreeMap<usize, (usize, Origin)>,
    heaps: BTreeMap<usize, (usize, Origin)>,
}

static REGIONS: Mutex<Regions> = Mutex::new(Regions {
    xmem: BTreeMap::new(),
    heaps: BTreeMap::new(),
});

/// The runtime made title memory `[at, at + len)` with `XMemVirtualAlloc`
/// (the title's protection, kind and flags, before the runtime drops the
/// console's bits). A reservation and a commit inside it are both kept;
/// the later and inner one answers for its bytes.
pub fn title_memory_allocated(at: usize, len: usize, protect: u32, kind: u32, flags: u64) {
    if !on() || at == 0 || len == 0 {
        return;
    }
    lock(&REGIONS).xmem.insert(at, (at.saturating_add(len), Origin::Xmem { protect, kind, flags }));
}

/// Memory `[at, at + len)` of a heap or a committed resource the title made
/// with heap type `kind` and CPU page property `cpu_pages`.
pub(crate) fn heap_memory(at: usize, len: usize, kind: u32, cpu_pages: u32) {
    if !on() || at == 0 || len == 0 {
        return;
    }
    lock(&REGIONS).heaps.insert(at, (at.saturating_add(len), Origin::Heap { kind, cpu_pages }));
}

/// Memory of a heap or committed resource at `at` is given back.
pub(crate) fn heap_memory_gone(at: usize) {
    if on() {
        lock(&REGIONS).heaps.remove(&at);
    }
}

/// The innermost recorded region holding `at`.
fn origin_in(map: &BTreeMap<usize, (usize, Origin)>, at: usize) -> Option<Origin> {
    map.range(..=at).rev().take(16).find(|(_, (end, _))| *end > at).map(|(_, (_, o))| *o)
}

fn mem_of(origin: Option<Origin>) -> Mem {
    const WRITECOMBINE: u32 = 0x400;
    const NOCACHE: u32 = 0x200;
    match origin {
        Some(Origin::Xmem { protect, .. }) if protect & WRITECOMBINE != 0 => Mem::WriteCombine,
        Some(Origin::Xmem { protect, .. }) if protect & NOCACHE != 0 => Mem::Uncached,
        Some(Origin::Xmem { .. }) => Mem::Cached,
        // Upload; custom with write-combined pages.
        Some(Origin::Heap { kind: 2, .. }) | Some(Origin::Heap { kind: 4, cpu_pages: 2 }) => Mem::WriteCombine,
        // Read-back; custom with write-back pages.
        Some(Origin::Heap { kind: 3, .. }) | Some(Origin::Heap { kind: 4, cpu_pages: 3 }) => Mem::Cached,
        Some(Origin::Heap { .. }) => Mem::DefaultHeap,
        None => Mem::Unknown,
    }
}

/// The class of bytes from `src` put back at `at`, and the title's
/// protection there (0: none recorded).
fn classify(src: Src, at: usize) -> (Class, u32) {
    let (heap, xmem) = {
        let r = lock(&REGIONS);
        (origin_in(&r.heaps, at), origin_in(&r.xmem, at))
    };
    let protect = match xmem {
        Some(Origin::Xmem { protect, .. }) => protect,
        _ => 0,
    };
    let view = match crate::inplace::view_at(at) {
        Some(len) if len >= LONG_VIEW => View::Long,
        Some(_) => View::Small,
        None if xmem.is_some() => View::Private,
        None => View::Other,
    };
    (Class { src, mem: mem_of(heap.or(xmem)), view }, protect)
}

// ---- Bytes put back -----------------------------------------------------

/// Bytes written and, of them, bytes that changed title memory.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Put {
    written: u64,
    changed: u64,
}

impl Put {
    fn add(&mut self, other: Put) {
        self.written += other.written;
        self.changed += other.changed;
    }
}

/// A destination range: the copy it came from and the copy's title range.
type RangeKey = (Src, usize, usize);

#[derive(Default)]
struct Tally {
    /// Since the last line, and since the start, by class.
    interval: HashMap<Class, Put>,
    total: HashMap<Class, Put>,
    /// Since the start, by range: its class, protection and bytes written.
    ranges: HashMap<RangeKey, (Class, u32, u64)>,
    /// The present of the first copy-back counted.
    first: Option<u64>,
}

static TALLY: OnceLock<Mutex<Tally>> = OnceLock::new();

fn tally() -> MutexGuard<'static, Tally> {
    lock(TALLY.get_or_init(Default::default))
}

/// Of `runs` (offset, bytes) of `merged`, which was written over `read`:
/// the bytes written, and those of them that changed.
pub(crate) fn counts(merged: &[u8], read: &[u8], runs: &[(usize, usize)]) -> (u64, u64) {
    let (mut written, mut changed) = (0u64, 0u64);
    for &(r, n) in runs {
        written += n as u64;
        changed += differing(&merged[r..r + n], &read[r..r + n]);
    }
    (written, changed)
}

/// The bytes where `a` and `b` (of one length) differ, eight at a time:
/// for each byte v of their difference, `((v & 0x7f) + 0x7f) | v` has its
/// top bit set exactly when v is not 0, and no sum carries into the next
/// byte.
fn differing(a: &[u8], b: &[u8]) -> u64 {
    const LOW: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let (aw, ar) = a.as_chunks::<8>();
    let (bw, br) = b.as_chunks::<8>();
    let mut n = 0u64;
    for (x, y) in aw.iter().zip(bw) {
        let v = u64::from_ne_bytes(*x) ^ u64::from_ne_bytes(*y);
        n += u64::from(((((v & LOW) + LOW) | v) & HIGH).count_ones());
    }
    n + ar.iter().zip(br).filter(|(x, y)| x != y).count() as u64
}

/// Runs `f`, our own reads and writes of title memory `[at, at + len)` in
/// place (the rows of a read-back): the armed blocks there are opened for
/// it, under the trap's lock, and armed again after. A sample lives on
/// through our writes: what it asks is whether the title touches the
/// block, whatever we write there meanwhile.
pub(crate) fn ours<R>(at: usize, len: usize, f: impl FnOnce() -> R) -> R {
    if ARMED.load(Relaxed) == 0 || len == 0 {
        return f();
    }
    // Held open (counted) while `f` runs, without the lock: `f` may fault
    // on a guard (a read-only block of view memory), whose handler asks
    // the trap, and the lock is not this thread's to take twice.
    let ids = {
        let mut t = trap();
        let ids = t.meeting(&[(at, len)], false);
        for &id in &ids {
            t.open(id);
        }
        ids
    };
    let r = f();
    if !ids.is_empty() {
        let mut t = trap();
        for &id in &ids {
            t.close(id);
        }
    }
    r
}

/// A merge put `runs` (offset, bytes) of `merged` into title memory at
/// `at`, where it had read `read`; the copy is `shadow`'s.
pub(crate) fn put(src: Src, range: (usize, usize), at: usize, merged: &[u8], read: &[u8], runs: &[(usize, usize)]) {
    let _cost = Cost::start();
    let (written, changed) = counts(merged, read, runs);
    let pieces: Vec<(usize, &[u8])> = runs.iter().map(|&(r, n)| (at + r, &merged[r..r + n])).collect();
    note(src, range, &pieces, Put { written, changed });
}

/// `pieces` (address, bytes) went into title memory from `src` (a
/// texture's rows, memory caught up), `changed` of their bytes changing
/// it.
pub(crate) fn wrote(src: Src, range: (usize, usize), pieces: &[(usize, &[u8])], changed: u64) {
    let _cost = Cost::start();
    let written = pieces.iter().map(|p| p.1.len() as u64).sum();
    note(src, range, pieces, Put { written, changed });
}

/// Counts what went back, keeps the echo's records and samples the blocks
/// written.
fn note(src: Src, range: (usize, usize), pieces: &[(usize, &[u8])], put: Put) {
    let Some(&(first, _)) = pieces.first() else {
        return;
    };
    let frame = crate::queue::presented();
    let (class, protect) = classify(src, first);
    {
        let mut t = tally();
        t.first.get_or_insert(frame);
        t.interval.entry(class).or_default().add(put);
        t.total.entry(class).or_default().add(put);
        let e = t.ranges.entry((src, range.0, range.1)).or_insert((class, protect, 0));
        e.2 += put.written;
    }
    // What was written in each block: (address, bytes, hash).
    let mut blocks: Vec<(usize, Vec<(usize, usize, u64)>, u64)> = Vec::new();
    for &(at, bytes) in pieces {
        let mut a = at;
        while a < at + bytes.len() {
            let block = a / BLOCK;
            let end = ((block + 1) * BLOCK).min(at + bytes.len());
            let part = (a, end - a, hash(&bytes[a - at..end - at]));
            match blocks.iter_mut().find(|b| b.0 == block) {
                Some(b) => {
                    b.1.push(part);
                    b.2 += part.1 as u64;
                }
                None => blocks.push((block, vec![part], part.1 as u64)),
            }
            a = end;
        }
    }
    for (block, parts, bytes) in blocks {
        // Every other address that shows the block's pages: a refresh of a
        // copy there takes our bytes too, and the title may read them
        // there. Looked up before the other locks (the views have one of
        // their own).
        let aliases: Vec<usize> = crate::inplace::aliases(block * BLOCK, BLOCK)
            .into_iter()
            .filter(|&(alias, len)| alias.is_multiple_of(BLOCK) && len == BLOCK && alias / BLOCK != block)
            .map(|(alias, _)| alias / BLOCK)
            .collect();
        {
            let mut echo = lock(&ECHO);
            for &(at, len, h) in &parts {
                record_hashed(&mut echo, at, len, h, frame);
                for &alias in &aliases {
                    record_hashed(&mut echo, alias * BLOCK + at % BLOCK, len, h, frame);
                }
            }
        }
        if !trap_on() {
            continue;
        }
        // A block sampled already: we wrote it again (through the kernel,
        // which went through it opened, `around`), and the sample goes on.
        if ARMED.load(Relaxed) > 0 && trap().rewrote(block, bytes, frame) {
            continue;
        }
        if !sampled(next_random(), one_in()) || !may_arm(block) {
            continue;
        }
        if ARMED.load(Relaxed) >= most() {
            STATS[S_SKIPPED].fetch_add(1, Relaxed);
            continue;
        }
        let mut all = vec![block];
        all.extend(aliases.iter().copied().filter(|a| *a != block));
        all.dedup();
        if trap().arm(&all, class, (src, range.0, range.1), bytes, frame) {
            STATS[S_STARTED].fetch_add(1, Relaxed);
        }
    }
}

/// Whether a draw of `random` samples at one in `n`.
fn sampled(random: u64, n: u64) -> bool {
    random.is_multiple_of(n.max(1))
}

/// A thread's own pseudo-random numbers (xorshift).
fn next_random() -> u64 {
    std::thread_local! {
        static STATE: std::cell::Cell<u64> = std::cell::Cell::new({
            // SAFETY: a plain query of the calling thread.
            let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
            0x9e37_79b9_7f4a_7c15 ^ (u64::from(thread) << 17) ^ 1
        });
    }
    STATE.with(|s| {
        let mut x = s.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.set(x);
        x >> 11
    })
}

#[cfg(test)]
static TEST_RANGES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
/// Tests: faults from our own executable count as the title's.
#[cfg(test)]
static TEST_TITLE: AtomicBool = AtomicBool::new(false);

/// Whether `block` may be armed: always in the title; in tests only the
/// tests' own blocks (other tests' memory is not theirs to arm).
fn may_arm(block: usize) -> bool {
    #[cfg(test)]
    {
        let at = block * BLOCK;
        lock(&TEST_RANGES).iter().any(|&(a, n)| a <= at && at + BLOCK <= a + n)
    }
    #[cfg(not(test))]
    {
        let _ = block;
        true
    }
}

// ---- The echo -----------------------------------------------------------

/// What we wrote, by block: (address, end, hash, present).
static ECHO: Mutex<BTreeMap<usize, Vec<(usize, usize, u64, u64)>>> = Mutex::new(BTreeMap::new());

/// Since the last line: bytes refreshed into copies, of them in copies in
/// the card's memory; echo bytes (ours, unchanged), of them in the card's
/// memory; bytes we wrote and the title changed since.
static ECHOED: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// A hash of `bytes`, to tell later whether they are the same.
fn hash(bytes: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut h = 0x9e37_79b9_7f4a_7c15u64 ^ bytes.len() as u64;
    let (words, rest) = bytes.as_chunks::<8>();
    for w in words {
        h = (h.rotate_left(5) ^ u64::from_le_bytes(*w)).wrapping_mul(K);
    }
    for &b in rest {
        h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^ (h >> 33)
}

/// Notes that we wrote `bytes` at `at` (within one block).
#[cfg(test)]
fn record(echo: &mut BTreeMap<usize, Vec<(usize, usize, u64, u64)>>, at: usize, bytes: &[u8], frame: u64) {
    record_hashed(echo, at, bytes.len(), hash(bytes), frame);
}

/// [`record`] of `len` bytes of hash `hash`.
fn record_hashed(echo: &mut BTreeMap<usize, Vec<(usize, usize, u64, u64)>>, at: usize, len: usize, hash: u64, frame: u64) {
    let end = at + len;
    let list = echo.entry(at / BLOCK).or_default();
    list.retain(|r| r.1 <= at || r.0 >= end);
    if list.len() >= RECORDS {
        list.remove(0);
    }
    list.push((at, end, hash, frame));
}

/// Of the records of `[from, from + copy.len())`, which now holds `copy`:
/// bytes we wrote that are unchanged, and bytes we wrote that changed.
/// The records compared, and those cut by the range, are done with.
fn compare(echo: &mut BTreeMap<usize, Vec<(usize, usize, u64, u64)>>, from: usize, copy: &[u8]) -> (u64, u64) {
    let to = from + copy.len();
    let (mut same, mut changed) = (0, 0);
    let blocks: Vec<usize> = echo.range(from / BLOCK..to.div_ceil(BLOCK)).map(|(b, _)| *b).collect();
    for block in blocks {
        let Some(list) = echo.get_mut(&block) else { continue };
        list.retain(|&(a, e, h, _)| {
            if e <= from || a >= to {
                return true;
            }
            if a >= from && e <= to {
                if hash(&copy[a - from..e - from]) == h {
                    same += (e - a) as u64;
                } else {
                    changed += (e - a) as u64;
                }
            }
            false
        });
        if list.is_empty() {
            echo.remove(&block);
        }
    }
    (same, changed)
}

/// A refresh copied title memory `[from, from + copy.len())` into a copy
/// (`card`: one in the card's memory, which sends it up next), which now
/// holds `copy`.
pub(crate) fn refreshed(from: usize, copy: &[u8], card: bool) {
    let _cost = Cost::start();
    let n = copy.len() as u64;
    ECHOED[0].fetch_add(n, Relaxed);
    if card {
        ECHOED[1].fetch_add(n, Relaxed);
    }
    let (same, changed) = compare(&mut lock(&ECHO), from, copy);
    ECHOED[2].fetch_add(same, Relaxed);
    if card {
        ECHOED[3].fetch_add(same, Relaxed);
    }
    ECHOED[4].fetch_add(changed, Relaxed);
}

// ---- The trap -----------------------------------------------------------

/// Who touched a block: title code (module and offset of the first title
/// frame), our executable (its offset), or neither found (the first
/// frame's module).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Who {
    Title(u32, usize),
    Ours(usize),
    Other(u32),
}

/// How a sample ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// Read by the title this many presents after our last copy-back
    /// into the block (after a write of the title's or not).
    Read(u64),
    /// Written by the title, no read seen.
    WrittenOnly,
    /// Untouched for [`LONGEST`] presents, while we wrote the block again
    /// this many times.
    Expired(u32),
    /// Touched by our own code first.
    Ours,
    /// Handed to a system call first.
    System,
    /// Remapped or freed first.
    Gone,
}

/// Samples and bytes in each way a sample ends.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Shares {
    /// Read by the presents of [`BY`] (the first bucket that holds it).
    read: [[u64; 2]; 4],
    /// Of the reads, after a write.
    read_after_write: [u64; 2],
    written_only: [u64; 2],
    expired: [u64; 2],
    /// Of the expired, those we wrote again meanwhile, and how often in
    /// all.
    rewritten: [u64; 2],
    rewrites: u64,
    ours: [u64; 2],
    system: [u64; 2],
    gone: [u64; 2],
}

impl Shares {
    fn add(&mut self, end: End, bytes: u64, after_write: bool) {
        let slot = match end {
            End::Read(d) => {
                if after_write {
                    self.read_after_write[0] += 1;
                    self.read_after_write[1] += bytes;
                }
                let i = BY.iter().position(|&b| d <= b).unwrap_or(BY.len() - 1);
                &mut self.read[i]
            }
            End::WrittenOnly => &mut self.written_only,
            End::Expired(rewrites) => {
                if rewrites > 0 {
                    self.rewritten[0] += 1;
                    self.rewritten[1] += bytes;
                    self.rewrites += u64::from(rewrites);
                }
                &mut self.expired
            }
            End::Ours => &mut self.ours,
            End::System => &mut self.system,
            End::Gone => &mut self.gone,
        };
        slot[0] += 1;
        slot[1] += bytes;
    }

    fn merge(&mut self, o: &Shares) {
        for i in 0..4 {
            for k in 0..2 {
                self.read[i][k] += o.read[i][k];
            }
        }
        for (a, b) in [
            (&mut self.read_after_write, &o.read_after_write),
            (&mut self.written_only, &o.written_only),
            (&mut self.expired, &o.expired),
            (&mut self.rewritten, &o.rewritten),
            (&mut self.ours, &o.ours),
            (&mut self.system, &o.system),
            (&mut self.gone, &o.gone),
        ] {
            a[0] += b[0];
            a[1] += b[1];
        }
        self.rewrites += o.rewrites;
    }

    /// Samples (k 0) or bytes (k 1) that count in the shares: all but our
    /// code's and those gone.
    fn counted(&self, k: usize) -> u64 {
        self.read.iter().map(|r| r[k]).sum::<u64>()
            + self.written_only[k]
            + self.expired[k]
            + self.system[k]
    }

    /// Of the counted, the share (k 0 samples, 1 bytes) read by the
    /// presents of `BY[i]`.
    fn read_by(&self, i: usize, k: usize) -> f64 {
        let n = self.counted(k);
        if n == 0 {
            return 0.0;
        }
        self.read[..=i].iter().map(|r| r[k]).sum::<u64>() as f64 / n as f64
    }

    fn share(&self, of: [u64; 2], k: usize) -> f64 {
        let n = self.counted(k);
        if n == 0 { 0.0 } else { of[k] as f64 / n as f64 }
    }
}

/// One sampled block.
struct Sample {
    /// The blocks armed (the one written and its other addresses), each
    /// with the protection it gets back.
    blocks: Vec<(usize, u32)>,
    /// Opened for a moment (a step over a write, a kernel call of ours).
    open: u32,
    /// The present of the copy-back that armed it, and of our last one
    /// into the block.
    frame: u64,
    last: u64,
    class: Class,
    range: RangeKey,
    /// Bytes our copy-backs wrote into the block while it was sampled.
    bytes: u64,
    /// Our copy-backs into it after the first.
    rewrites: u32,
    /// The title wrote it first.
    wrote: bool,
    writes: u32,
}

#[derive(Default)]
struct Trap {
    next: u64,
    samples: HashMap<u64, Sample>,
    /// Armed block → its sample.
    blocks: BTreeMap<usize, u64>,
    classes: HashMap<Class, Shares>,
    ranges: HashMap<RangeKey, Shares>,
    /// First accesses (and reads after writes) by code: reads, writes.
    sites: HashMap<Who, [u64; 2]>,
    /// The blocks of the samples that ended last, oldest first, and how
    /// often each is in the list: a fault there may be of a thread that
    /// met the block armed ([`state_at`]).
    recent: std::collections::VecDeque<usize>,
    recent_count: HashMap<usize, u32>,
}

/// Blocks kept in [`Trap::recent`].
const RECENT: usize = 4096;

/// Whether a sample was ever armed (no fault is the trap's before).
static EVER: AtomicBool = AtomicBool::new(false);

static TRAP: OnceLock<Mutex<Trap>> = OnceLock::new();
/// Samples armed now (read without the lock).
static ARMED: AtomicUsize = AtomicUsize::new(0);

fn trap() -> MutexGuard<'static, Trap> {
    lock(TRAP.get_or_init(Default::default))
}

/// Since the last line: samples armed, not armed at [`most`], faults, and
/// kernel calls of ours that met an armed block ([`around`]).
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
const S_STARTED: usize = 0;
const S_SKIPPED: usize = 1;
const S_FAULTS: usize = 2;
const S_OPENED: usize = 3;

fn set_protection(block: usize, protection: u32) -> Option<u32> {
    let mut old = 0;
    // SAFETY: changes the protection of one 64 KiB block of title memory
    // only; the trap gives it back.
    let ok = unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, protection, &mut old) } != 0;
    ok.then_some(old)
}

/// The protection of `block` now, if committed.
fn protection_of(block: usize) -> Option<u32> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, VirtualQuery};
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery((block * BLOCK) as *const _, &mut info, size_of_val(&info)) };
    (n != 0 && info.State == MEM_COMMIT).then_some(info.Protect)
}

/// Whether a protection lets nothing through (or traps by itself).
fn closed(protection: u32) -> bool {
    protection & 0xff == PAGE_NOACCESS || protection & PAGE_GUARD != 0 || protection == 0
}

impl Trap {
    /// Arms `blocks` (the first is the one written) as one sample. False if
    /// one is armed already or the first cannot be.
    fn arm(&mut self, blocks: &[usize], class: Class, range: RangeKey, bytes: u64, frame: u64) -> bool {
        if blocks.iter().any(|b| self.blocks.contains_key(b)) {
            return false;
        }
        install();
        // Before the first block is made inaccessible: a fault there looks
        // at the lists only once this is set (and then waits for this lock).
        EVER.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut done: Vec<(usize, u32)> = Vec::new();
        for (i, &block) in blocks.iter().enumerate() {
            match set_protection(block, PAGE_NOACCESS) {
                // Inaccessible already, or a guard page: not ours to trap.
                Some(old) if closed(old) => {
                    let _ = set_protection(block, old);
                }
                Some(old) => {
                    done.push((block, old));
                    continue;
                }
                None => {}
            }
            if i == 0 {
                for &(b, old) in &done {
                    let _ = set_protection(b, old);
                }
                return false;
            }
        }
        self.next += 1;
        let id = self.next;
        for &(b, _) in &done {
            self.blocks.insert(b, id);
        }
        self.samples.insert(id, Sample {
                blocks: done,
                open: 0,
                frame,
                last: frame,
                class,
                range,
                bytes,
                rewrites: 0,
                wrote: false,
                writes: 0,
            });
        ARMED.store(self.samples.len(), Relaxed);
        true
    }

    /// Our copy-back wrote `bytes` into `block` again at present `frame`:
    /// whether a sample holds it (it goes on, counting the write).
    fn rewrote(&mut self, block: usize, bytes: u64, frame: u64) -> bool {
        let Some(&id) = self.blocks.get(&block) else {
            return false;
        };
        if let Some(s) = self.samples.get_mut(&id) {
            s.bytes += bytes;
            s.rewrites += 1;
            s.last = frame;
        }
        true
    }

    /// The samples whose blocks meet one of `ranges` (`closed_only`: not
    /// open now).
    fn meeting(&self, ranges: &[(usize, usize)], closed_only: bool) -> Vec<u64> {
        let mut ids: Vec<u64> = Vec::new();
        for &(at, len) in ranges {
            if len == 0 {
                continue;
            }
            let (first, last) = (at / BLOCK, at.saturating_add(len - 1) / BLOCK);
            for (_, &id) in self.blocks.range(first..=last) {
                if !ids.contains(&id) && (!closed_only || self.samples.get(&id).is_some_and(|s| s.open == 0)) {
                    ids.push(id);
                }
            }
        }
        ids
    }

    /// Ends sample `id` as `end`; `give_back`: its blocks get their
    /// protection back where they are still inaccessible (the memory may
    /// have changed under them since).
    fn end(&mut self, id: u64, end: End, give_back: bool) {
        let Some(s) = self.samples.remove(&id) else {
            return;
        };
        for &(block, protection) in &s.blocks {
            self.blocks.remove(&block);
            if give_back && protection_of(block).is_some_and(|p| p & 0xff == PAGE_NOACCESS) {
                let _ = set_protection(block, protection);
            }
            self.recent.push_back(block);
            *self.recent_count.entry(block).or_default() += 1;
            if self.recent.len() > RECENT
                && let Some(old) = self.recent.pop_front()
                && let Some(n) = self.recent_count.get_mut(&old)
            {
                *n -= 1;
                if *n == 0 {
                    self.recent_count.remove(&old);
                }
            }
        }
        ARMED.store(self.samples.len(), Relaxed);
        self.classes.entry(s.class).or_default().add(end, s.bytes, s.wrote);
        self.ranges.entry(s.range).or_default().add(end, s.bytes, s.wrote);
    }

    /// Gives sample `id`'s blocks their protection for a moment. Counted:
    /// several may hold a sample open at once (a step over a write on each
    /// of two threads, a copy of ours), and only the last [`Trap::close`]
    /// makes it inaccessible again.
    fn open(&mut self, id: u64) {
        if let Some(s) = self.samples.get_mut(&id) {
            if s.open == 0 {
                for &(block, protection) in &s.blocks {
                    let _ = set_protection(block, protection);
                }
            }
            s.open += 1;
        }
    }

    /// Undoes one [`Trap::open`]; the last makes the blocks inaccessible
    /// again, keeping what each had meanwhile to give back later.
    fn close(&mut self, id: u64) {
        if let Some(s) = self.samples.get_mut(&id) {
            s.open = s.open.saturating_sub(1);
            if s.open > 0 {
                return;
            }
            for (block, protection) in &mut s.blocks {
                if let Some(old) = set_protection(*block, PAGE_NOACCESS)
                    && !closed(old)
                {
                    *protection = old;
                }
            }
        }
    }
}

/// Runs `op`, a kernel call of ours that reads or writes `ranges` of
/// memory and says whether it moved every byte. The kernel fails on an
/// inaccessible page: if `op` fails where blocks are armed (armed before
/// the call or while it ran), it runs again with them opened, under the
/// trap's lock, and they are armed again after. The first run takes no
/// lock: nearly every call meets no armed block, and one lock over all our
/// copies would make them take turns. (A lock taken only to look, then
/// let go for the call, left a block armed between the look and the call
/// to fail the call.) Calling `op` again is harmless: a copy of the same
/// bytes to the same place.
pub(crate) fn around(ranges: &[(usize, usize)], mut op: impl FnMut() -> bool) -> bool {
    if op() {
        return true;
    }
    if !EVER.load(Relaxed) {
        return false;
    }
    let cost = Cost::start();
    let mut t = trap();
    // Again with the lock held whatever it finds: no block is armed, and
    // none open now is closed, until the call is done. The kernel's call
    // raises no fault, so the lock is never asked for by this thread
    // meanwhile.
    let ids = t.meeting(ranges, true);
    if !ids.is_empty() {
        STATS[S_OPENED].fetch_add(1, Relaxed);
    }
    for &id in &ids {
        t.open(id);
    }
    let started = std::time::Instant::now();
    let r = op();
    let took = started.elapsed().as_micros() as u64;
    for &id in &ids {
        t.close(id);
    }
    drop(t);
    drop(cost);
    // The call's own time is not the census's.
    COST_US.fetch_sub(took.min(COST_US.load(Relaxed)), Relaxed);
    r
}

/// `VirtualProtect` of `[at, at + len)` (whole blocks) for the guards of
/// view memory: an armed block stays inaccessible and gets `protection`
/// back when its sample ends; one open for a moment takes it now too.
/// Whether every block took it.
pub(crate) fn protect(at: usize, len: usize, protection: u32) -> bool {
    let set = |a: usize, n: usize| {
        let mut old = 0;
        // SAFETY: the caller's range of title memory; only its protection
        // changes.
        n == 0 || unsafe { VirtualProtect(a as *const _, n, protection, &mut old) } != 0
    };
    // (Tests call it directly, the trap off.)
    if !(trap_on() || cfg!(test)) || len == 0 {
        return set(at, len);
    }
    // Under the trap's lock even with nothing armed, and the protection
    // set before it is let go: a block armed between a look at the count
    // and the call would lose its trap to the guards' protection, and the
    // guards would take a block for read-only that the trap gives back
    // writable (run speed-s2-census: two write faults of the title's
    // passed on unhandled, 56 s in).
    let mut t = trap();
    let (first, last) = (at / BLOCK, (at + len - 1) / BLOCK);
    let armed: Vec<(usize, u64)> = t.blocks.range(first..=last).map(|(&b, &id)| (b, id)).collect();
    if armed.is_empty() {
        let ok = set(at, len);
        drop(t);
        return ok;
    }
    let _cost = Cost::start();
    let (mut ok, mut from) = (true, at);
    for (block, id) in armed {
        let Some(s) = t.samples.get_mut(&id) else { continue };
        if let Some(b) = s.blocks.iter_mut().find(|b| b.0 == block) {
            b.1 = protection;
        }
        if s.open == 0 {
            ok &= set(from, (block * BLOCK).saturating_sub(from));
            from = (block + 1) * BLOCK;
        }
    }
    if from < at + len {
        ok &= set(from, at + len - from);
    }
    ok
}

/// Whether `at` lies in an armed block that is inaccessible now (a fault
/// there is the trap's, not a guard's).
pub(crate) fn closed_at(at: usize) -> bool {
    ARMED.load(Relaxed) > 0 && state_at(at) == Block::Closed
}

/// Whether the block of `at` is armed, or was lately (a fault there may be
/// one of the trap's, its protection changing under the handlers' looks).
pub(crate) fn related(at: usize) -> bool {
    state_at(at) != Block::None && retry_again(at)
}

/// What the block of `at` is to the trap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    /// Armed and inaccessible.
    Closed,
    /// Armed and opened for a moment, or its sample ended lately: a thread
    /// may have faulted while it was inaccessible.
    Open,
    /// Nothing of the trap's.
    None,
}

fn state_at(at: usize) -> Block {
    if !EVER.load(std::sync::atomic::Ordering::SeqCst) {
        return Block::None;
    }
    let block = at / BLOCK;
    let t = trap();
    match t.blocks.get(&block).and_then(|id| t.samples.get(id)) {
        Some(s) if s.open == 0 => Block::Closed,
        Some(_) => Block::Open,
        None if t.recent_count.contains_key(&block) => Block::Open,
        None => Block::None,
    }
}

/// A system call is about to write `[at, at + len)`, or DirectStorage
/// wrote the pages it shows: the samples there end, opened.
pub(crate) fn system(at: usize, len: usize) {
    if ARMED.load(Relaxed) == 0 {
        return;
    }
    let _cost = Cost::start();
    let mut t = trap();
    for id in t.meeting(&[(at, len)], false) {
        t.end(id, End::System, true);
    }
}

/// The runtime remaps or frees `[at, at + len)`: the samples there end.
pub(crate) fn gone(at: usize, len: usize) {
    if ARMED.load(Relaxed) == 0 {
        return;
    }
    let _cost = Cost::start();
    let mut t = trap();
    for id in t.meeting(&[(at, len)], false) {
        t.end(id, End::Gone, true);
    }
}

/// Samples untouched for [`LONGEST`] presents end.
fn expire(frame: u64) {
    if ARMED.load(Relaxed) == 0 {
        return;
    }
    let mut t = trap();
    let old: Vec<u64> = t.samples.iter().filter(|(_, s)| frame.saturating_sub(s.frame) > LONGEST).map(|(&id, _)| id).collect();
    for id in old {
        let end = match t.samples.get(&id) {
            Some(s) if s.wrote => End::WrittenOnly,
            Some(s) => End::Expired(s.rewrites),
            None => continue,
        };
        t.end(id, end, true);
    }
}

std::thread_local! {
    /// Samples this thread stepped over a write to, to arm again after the
    /// step.
    static STEP: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The kinds of module code is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    System,
    Ours,
    Title,
}

struct Module {
    base: usize,
    end: usize,
    kind: Kind,
    name: String,
}

static MODULES: Mutex<Vec<Module>> = Mutex::new(Vec::new());

/// The module holding `at`: its index, kind and base.
fn module(at: usize) -> Option<(u32, Kind, usize)> {
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
        GetModuleHandleExW, GetModuleHandleW,
    };
    use windows_sys::Win32::System::ProcessStatus::{K32GetModuleInformation, MODULEINFO};
    {
        let m = lock(&MODULES);
        if let Some(i) = m.iter().position(|m| m.base <= at && at < m.end) {
            return Some((i as u32, m[i].kind, m[i].base));
        }
    }
    let mut handle: HMODULE = std::ptr::null_mut();
    // SAFETY: looks up the module holding `at`; no reference taken.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            at as *const u16,
            &mut handle,
        )
    };
    if found == 0 {
        return None;
    }
    // SAFETY: plain data filled in by the query.
    let mut info: MODULEINFO = unsafe { std::mem::zeroed() };
    // SAFETY: a loaded module of this process; the structure's size is passed.
    let sized = unsafe {
        K32GetModuleInformation(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            handle,
            &mut info,
            size_of::<MODULEINFO>() as u32,
        )
    } != 0;
    let mut path = [0u16; 520];
    // SAFETY: a loaded module; the buffer's length is passed.
    let n = unsafe { GetModuleFileNameW(handle, path.as_mut_ptr(), path.len() as u32) };
    let path = String::from_utf16_lossy(&path[..n as usize]);
    // SAFETY: the process's own executable, always loaded.
    let exe = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    let base = handle as usize;
    let name = path.rsplit('\\').next().unwrap_or(&path).to_owned();
    let kind = kind_of(base == exe, &name);
    let end = if sized { base + info.SizeOfImage as usize } else { at + 1 };
    let mut m = lock(&MODULES);
    m.push(Module { base, end, kind, name });
    Some(((m.len() - 1) as u32, kind, base))
}

/// A module's kind by its file name: the title's images are mapped under
/// the loader's names for them (`victory-loader`, `prepare`); everything
/// else that is not our executable (Windows, the driver, the D3D12 runtime
/// and DirectStorage beside us) is stepped over on the way up a stack.
fn kind_of(ours: bool, name: &str) -> Kind {
    if ours {
        Kind::Ours
    } else if name.to_ascii_lowercase().starts_with("victory-image-") {
        Kind::Title
    } else {
        Kind::System
    }
}

fn module_name(i: u32) -> String {
    lock(&MODULES).get(i as usize).map_or_else(|| "?".into(), |m| m.name.clone())
}

/// `CONTEXT` on a 16-byte line, as `RtlVirtualUnwind` writes it.
#[cfg(target_arch = "x86_64")]
#[repr(C, align(16))]
struct Aligned16(windows_sys::Win32::System::Diagnostics::Debug::CONTEXT);

/// Whose code made the access of `context` (the faulting thread's): the
/// first frame up its stack outside the Windows folder decides.
#[cfg(target_arch = "x86_64")]
fn who(context: &windows_sys::Win32::System::Diagnostics::Debug::CONTEXT) -> Who {
    use windows_sys::Win32::System::Diagnostics::Debug::{RtlLookupFunctionEntry, RtlVirtualUnwind, UNW_FLAG_NHANDLER};
    let mut aligned = Aligned16(*context);
    let c = &mut aligned.0;
    let (mut low, mut high) = (0usize, 0usize);
    // SAFETY: the calling thread's own limits, which is the faulting one.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits(&mut low, &mut high) };
    let mut first: Option<u32> = None;
    for _ in 0..24 {
        let rip = c.Rip as usize;
        match module(rip) {
            Some((i, Kind::Title, base)) => return Who::Title(i, rip - base),
            Some((_, Kind::Ours, base)) => return Who::Ours(rip - base),
            Some((i, Kind::System, _)) => {
                first.get_or_insert(i);
            }
            None => {}
        }
        let rsp = c.Rsp as usize;
        if rsp < low || rsp + 8 > high {
            break;
        }
        let mut image = 0u64;
        // SAFETY: looks up the function table entry covering `Rip`, if any.
        let entry = unsafe { RtlLookupFunctionEntry(c.Rip, &mut image, std::ptr::null_mut()) };
        if entry.is_null() {
            // A leaf: its return address is at the stack's top.
            // SAFETY: `rsp` is inside this thread's stack.
            c.Rip = unsafe { (rsp as *const u64).read() };
            c.Rsp += 8;
        } else {
            let (mut data, mut frame) = (std::ptr::null_mut(), 0u64);
            // SAFETY: `entry` belongs to `image`; the context is our copy.
            unsafe { RtlVirtualUnwind(UNW_FLAG_NHANDLER, image, c.Rip, entry, c, &mut data, &mut frame, std::ptr::null_mut()) };
        }
        if c.Rip == 0 {
            break;
        }
    }
    Who::Other(first.unwrap_or(u32::MAX))
}

/// Whether `at` is committed memory that allows a read (`write`: a write)
/// now.
fn allows(at: usize, write: bool) -> bool {
    page_protection(at).is_some_and(|p| permits(p, write))
}

/// Whether protection `p` allows a read (`write`: a write).
fn permits(p: u32, write: bool) -> bool {
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_READONLY, PAGE_READWRITE};
    if p & PAGE_GUARD != 0 {
        return false;
    }
    let p = p & 0xff;
    if write {
        p == PAGE_READWRITE || p == PAGE_EXECUTE_READWRITE
    } else {
        matches!(p, PAGE_READONLY | PAGE_READWRITE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE)
    }
}

/// The protection of the page holding `at` now; `None` if not committed.
/// Asked of the working set first (one page, no walk: `VirtualQuery`
/// walks to the end of the pages that share the page's state, which in a
/// guarded heap is milliseconds, and every guard fault asks), then of
/// `VirtualQuery` for a page not in it (an inaccessible one is not).
fn page_protection(at: usize) -> Option<u32> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, VirtualQuery};
    use windows_sys::Win32::System::ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION};
    // SAFETY: plain data.
    let mut entry: PSAPI_WORKING_SET_EX_INFORMATION = unsafe { std::mem::zeroed() };
    entry.VirtualAddress = (at & !0xfff) as *mut _;
    // SAFETY: one entry of the size given; our own process.
    let asked = unsafe {
        K32QueryWorkingSetEx(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            (&raw mut entry).cast(),
            size_of::<PSAPI_WORKING_SET_EX_INFORMATION>() as u32,
        )
    } != 0;
    // SAFETY: plain data the query filled in.
    let flags = unsafe { entry.VirtualAttributes.Flags };
    // Bit 0: in the working set; bits 4-14: the page's Win32 protection.
    if asked && flags & 1 != 0 {
        return Some(((flags >> 4) & 0x7ff) as u32);
    }
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
    (n != 0 && info.State == MEM_COMMIT).then_some(info.Protect)
}

/// What the handler does with an access to an armed block, under the
/// trap's lock. `Some(step)`: the access goes on (`step`: under a single
/// step, the sample to arm again after it); `None`: not the trap's.
fn take(t: &mut Trap, at: usize, write: bool, who: Who, frame: u64) -> Option<Option<u64>> {
    let &id = t.blocks.get(&(at / BLOCK))?;
    let (open, armed_at, wrote) = {
        let s = t.samples.get(&id)?;
        (s.open, s.last, s.wrote)
    };
    if open > 0 {
        // Opened by another thread since this one faulted.
        return allows(at, write).then_some(None);
    }
    STATS[S_FAULTS].fetch_add(1, Relaxed);
    let d = frame.saturating_sub(armed_at);
    #[cfg(test)]
    let who = match who {
        Who::Ours(offset) if TEST_TITLE.load(Relaxed) => Who::Title(u32::MAX, offset),
        other => other,
    };
    t.sites.entry(who).or_default()[usize::from(write)] += 1;
    // Each way out gives the blocks their protection back: the access
    // runs again when the handler returns.
    if let Who::Ours(_) = who {
        t.end(id, if wrote { End::WrittenOnly } else { End::Ours }, true);
        return Some(None);
    }
    if !write {
        t.end(id, End::Read(d), true);
        return Some(None);
    }
    let writes = {
        let s = t.samples.get_mut(&id)?;
        s.wrote = true;
        s.writes += 1;
        s.writes
    };
    if writes > WRITES_FOLLOWED {
        t.end(id, End::WrittenOnly, true);
        return Some(None);
    }
    t.open(id);
    Some(Some(id))
}

const TRAP_FLAG: u32 = 0x100;

/// The trap's handler (and, for a write to a block armed after the trap's
/// handler had passed it on, the guards' handler calls it:
/// `crate::watch`). Rules: an access to a block armed and inaccessible now
/// is the trap's; an access the block's protection allows now is retried,
/// whatever the lists say (the block was opened since the fault: a step
/// of another thread's, a copy of ours, the sample's end); anything else
/// is passed on (a guard's write to a read-only block, the title's own
/// fault).
///
/// # Safety
/// `info` is the exception being dispatched, as the system passes it.
pub(crate) unsafe extern "system" fn on_fault(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, EXCEPTION_SINGLE_STEP, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH};
    // SAFETY: the system passes the exception being dispatched and the
    // faulting thread's context.
    let (r, context) = unsafe { (&*(*info).ExceptionRecord, &mut *(*info).ContextRecord) };
    if r.ExceptionCode == EXCEPTION_SINGLE_STEP as NTSTATUS {
        let ids = STEP.with(|s| std::mem::take(&mut *s.borrow_mut()));
        if ids.is_empty() {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        context.EFlags &= !TRAP_FLAG;
        let mut t = trap();
        for id in ids {
            t.close(id);
        }
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    if r.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS || r.NumberParameters < 2 {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let (at, write) = (r.ExceptionInformation[1], r.ExceptionInformation[0] == 1);
    // Looked at again while the lists and the page say different things
    // for a moment: another thread is arming, opening or closing the block.
    for _ in 0..8 {
        let state = state_at(at);
        if state == Block::Closed {
            let _cost = Cost::start();
            #[cfg(target_arch = "x86_64")]
            let who = who(context);
            #[cfg(not(target_arch = "x86_64"))]
            let who = Who::Other(u32::MAX);
            let frame = crate::queue::presented();
            let mut t = trap();
            match take(&mut t, at, write, who, frame) {
                Some(Some(id)) => {
                    STEP.with(|s| s.borrow_mut().push(id));
                    context.EFlags |= TRAP_FLAG;
                    return EXCEPTION_CONTINUE_EXECUTION;
                }
                Some(None) => return EXCEPTION_CONTINUE_EXECUTION,
                // Ended or opened between the look and the lock.
                None => continue,
            }
        }
        match page_protection(at) {
            // Allowed now: the access runs again (opened since it faulted).
            Some(p) if permits(p, write) => return EXCEPTION_CONTINUE_EXECUTION,
            // Inaccessible, and the trap's a moment ago (being closed or
            // armed again by another thread): again, and the fault that
            // follows is the trap's.
            Some(p) if p & 0xff == PAGE_NOACCESS && state == Block::Open && retry_again(at) => return EXCEPTION_CONTINUE_EXECUTION,
            // Inaccessible and not the trap's when looked at: perhaps being
            // armed now; look again.
            Some(p) if p & 0xff == PAGE_NOACCESS => {}
            // A write to a read-only block: a guard's (`crate::watch`),
            // taken here when the block is the trap's or was lately (the
            // guards' handler may have run before this one, while the block
            // was inaccessible); else the guards' handler's.
            Some(_) if write && state == Block::Open => {
                if crate::watch::guard_write(at) || retry_again(at) {
                    return EXCEPTION_CONTINUE_EXECUTION;
                }
                return EXCEPTION_CONTINUE_SEARCH;
            }
            // Uncommitted memory, a guard's write to a block not the trap's,
            // the title's own fault.
            _ => return EXCEPTION_CONTINUE_SEARCH,
        }
        std::thread::yield_now();
    }
    EXCEPTION_CONTINUE_SEARCH
}

/// Whether a fault at `at` may run again once more: the trap's lists and
/// the page's protection say different things for a moment while another
/// thread changes them, but not for long. Counted per thread and address
/// within a second; past a million there, the fault is passed on (it would
/// else spin for good).
fn retry_again(at: usize) -> bool {
    std::thread_local! {
        static LAST: std::cell::Cell<(usize, u64, u32)> = const { std::cell::Cell::new((0, 0, 0)) };
    }
    // SAFETY: a plain query.
    let now = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
    LAST.with(|l| {
        let (last, since, n) = l.get();
        let (since, n) = if last == at && now.saturating_sub(since) < 1000 { (since, n + 1) } else { (now, 1) };
        l.set((at, since, n));
        n < 1_000_000
    })
}

/// Registers the handler, once.
fn install() {
    use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: the handler takes this module's locks only (and the loader's,
    // to name modules) and changes the protection of blocks it armed.
    ONCE.call_once(|| unsafe {
        AddVectoredExceptionHandler(1, Some(on_fault));

    });
}

// ---- Lines --------------------------------------------------------------

static LINES: AtomicU64 = AtomicU64::new(0);
/// Presents in lines that put back a MiB or more a frame ([`line`]).
static BUSY_FRAMES: AtomicU64 = AtomicU64::new(0);
/// Whether anything was counted yet (no line before).
static STARTED: AtomicBool = AtomicBool::new(false);

/// After the frame-rate line: what went back per frame since the last one;
/// every [`SUMMARY_EVERY`] lines, the summary since the start.
pub(crate) fn line(frames: f64) {
    if !on() {
        return;
    }
    let frame = crate::queue::presented();
    expire(frame);
    {
        let mut echo = lock(&ECHO);
        echo.retain(|_, list| {
            list.retain(|r| frame.saturating_sub(r.3) <= LONGEST);
            !list.is_empty()
        });
    }
    let interval = std::mem::take(&mut tally().interval);
    let [started, skipped, faults, opened] = [0, 1, 2, 3].map(|i| STATS[i].swap(0, Relaxed) as f64 / frames);
    let echo: Vec<f64> = ECHOED.iter().map(|e| e.swap(0, Relaxed) as f64 / frames / (1 << 20) as f64).collect();
    let cost = COST_US.swap(0, Relaxed) as f64 / 1e3 / frames;
    if interval.is_empty() && !STARTED.load(Relaxed) {
        return;
    }
    STARTED.store(true, Relaxed);
    let mb = |v: u64| v as f64 / frames / (1 << 20) as f64;
    let mut all = Put::default();
    let mut by_mem: HashMap<Mem, u64> = HashMap::new();
    let mut by_view: HashMap<View, u64> = HashMap::new();
    let mut by_src: HashMap<Src, u64> = HashMap::new();
    // The summary's frames: those of lines that put back a MiB or more a
    // frame (the world's), not the menus' at 30 a second (run
    // speed-s2-census-count: 20.7 MB a frame over all presents, 52 in the
    // world).
    if interval.values().map(|p| p.written).sum::<u64>() as f64 / frames >= (1 << 20) as f64 {
        BUSY_FRAMES.fetch_add(frames as u64, Relaxed);
    }
    for (c, p) in &interval {
        all.add(*p);
        *by_mem.entry(c.mem).or_default() += p.written;
        *by_view.entry(c.view).or_default() += p.written;
        *by_src.entry(c.src).or_default() += p.written;
    }
    let list = |parts: Vec<(&str, u64)>| {
        parts.iter().filter(|p| p.1 > 0).map(|(n, v)| format!("{n} {:.2}", mb(*v))).collect::<Vec<_>>().join(", ")
    };
    tracing::info!(
        "copied back per frame (VICTORY_BACK_CENSUS): {:.2} MB written to title memory, {:.2} MB of it changed it, {:.3} MB \
         written as it was; by memory: {}; by view: {}; by copy: {}; samples: {} armed now, {started:.1} armed a frame \
         ({skipped:.1} left out at VICTORY_BACK_CENSUS_MOST), {faults:.1} faults, {opened:.1} kernel calls of ours opened them; refreshes copied {:.2} MB into copies \
         ({:.2} MB into copies in the card's memory), {:.2} MB of it bytes we put back, unchanged ({:.2} MB in the card's \
         memory), {:.2} MB bytes we put back that the title changed since; the census took {cost:.2} ms",
        mb(all.written),
        mb(all.changed),
        mb(all.written - all.changed),
        list(Mem::ALL.iter().map(|m| (m.name(), by_mem.get(m).copied().unwrap_or(0))).collect()),
        list(View::ALL.iter().map(|v| (v.name(), by_view.get(v).copied().unwrap_or(0))).collect()),
        list(Src::ALL.iter().map(|s| (s.name(), by_src.get(s).copied().unwrap_or(0))).collect()),
        ARMED.load(Relaxed),
        echo[0],
        echo[1],
        echo[2],
        echo[3],
        echo[4],
    );
    if LINES.fetch_add(1, Relaxed) % SUMMARY_EVERY == SUMMARY_EVERY - 1 {
        summary(frame);
    }
}

/// `n` of `of` as a percentage.
fn pct(v: f64) -> String {
    format!("{:.1}%", v * 100.0)
}

/// The shares of `s` as one text.
fn shares_text(s: &Shares) -> String {
    let rewrites = if s.rewritten[0] > 0 { s.rewrites as f64 / s.rewritten[0] as f64 } else { 0.0 };
    format!(
        "{} samples ({:.1} MB put back in them) counted: read by 1/4/16/64 presents after our last write {}/{}/{}/{} (by \
         bytes {}/{}/{}/{}; {} after a write of the title's), written only {}, untouched for 64 presents {} (by bytes {}; \
         {} of the samples rewritten by us meanwhile, {rewrites:.1} times on average), handed to a system call {}; left \
         out: our code first {}, remapped or freed first {}",
        s.counted(0),
        s.counted(1) as f64 / (1 << 20) as f64,
        pct(s.read_by(0, 0)),
        pct(s.read_by(1, 0)),
        pct(s.read_by(2, 0)),
        pct(s.read_by(3, 0)),
        pct(s.read_by(0, 1)),
        pct(s.read_by(1, 1)),
        pct(s.read_by(2, 1)),
        pct(s.read_by(3, 1)),
        pct(s.share(s.read_after_write, 0)),
        pct(s.share(s.written_only, 0)),
        pct(s.share(s.expired, 0)),
        pct(s.share(s.expired, 1)),
        pct(s.share(s.rewritten, 0)),
        pct(s.share(s.system, 0)),
        s.ours[0],
        s.gone[0],
    )
}

/// The summary since the start.
fn summary(frame: u64) {
    let (total, ranges, first) = {
        let t = tally();
        (t.total.clone(), t.ranges.clone(), t.first.unwrap_or(frame))
    };
    let presents = frame.saturating_sub(first);
    let frames = BUSY_FRAMES.load(Relaxed).max(1) as f64;
    let mb = |v: u64| v as f64 / frames / (1 << 20) as f64;
    let (classes, range_shares, sites) = {
        let t = trap();
        (t.classes.clone(), t.ranges.clone(), t.sites.clone())
    };
    let mut all = Put::default();
    let mut everything = Shares::default();
    for p in total.values() {
        all.add(*p);
    }
    for s in classes.values() {
        everything.merge(s);
    }
    tracing::info!(
        "copied back since the start (VICTORY_BACK_CENSUS, {presents} presents; \"a frame\" is of the {frames:.0} of them in \
         lines that put back a MiB or more a frame): {:.2} MB a frame written, {:.2} MB of it \
         changed title memory; of all sampled blocks: {}",
        mb(all.written),
        mb(all.changed),
        shares_text(&everything)
    );
    // By each part of the class alone, then by whole class.
    let mut by_mem: HashMap<Mem, (Put, Shares)> = HashMap::new();
    let mut by_view: HashMap<View, (Put, Shares)> = HashMap::new();
    let mut by_src: HashMap<Src, (Put, Shares)> = HashMap::new();
    let mut keys: Vec<Class> = total.keys().chain(classes.keys()).copied().collect();
    keys.sort();
    keys.dedup();
    for c in &keys {
        let p = total.get(c).copied().unwrap_or_default();
        let s = classes.get(c).copied().unwrap_or_default();
        for e in [by_mem.entry(c.mem).or_default(), by_view.entry(c.view).or_default(), by_src.entry(c.src).or_default()] {
            e.0.add(p);
            e.1.merge(&s);
        }
    }
    for m in Mem::ALL {
        if let Some((p, s)) = by_mem.get(&m) {
            tracing::info!("copied back, memory {}: {:.2} MB a frame ({:.2} changed); {}", m.name(), mb(p.written), mb(p.changed), shares_text(s));
        }
    }
    for v in View::ALL {
        if let Some((p, s)) = by_view.get(&v) {
            tracing::info!("copied back, {}: {:.2} MB a frame ({:.2} changed); {}", v.name(), mb(p.written), mb(p.changed), shares_text(s));
        }
    }
    for src in Src::ALL {
        if let Some((p, s)) = by_src.get(&src) {
            tracing::info!("copied back, from {}: {:.2} MB a frame ({:.2} changed); {}", src.name(), mb(p.written), mb(p.changed), shares_text(s));
        }
    }
    keys.sort_by_key(|c| std::cmp::Reverse(total.get(c).map_or(0, |p| p.written)));
    for c in &keys {
        let p = total.get(c).copied().unwrap_or_default();
        let s = classes.get(c).copied().unwrap_or_default();
        tracing::info!("copied back, class {}: {:.2} MB a frame ({:.2} changed); {}", c.name(), mb(p.written), mb(p.changed), shares_text(&s));
    }
    let mut top: Vec<(&RangeKey, &(Class, u32, u64))> = ranges.iter().collect();
    top.sort_by_key(|(k, v)| (std::cmp::Reverse(v.2), **k));
    for (i, (key, (class, protect, bytes))) in top.into_iter().take(10).enumerate() {
        let s = range_shares.get(key).copied().unwrap_or_default();
        tracing::info!(
            "copied back, range {}: {:#x}+{:#x} ({:.2} MB), {}, the title's protection {protect:#x}: {:.3} MB a frame; {} samples, \
             read by 64 presents {} (by 1: {}), written only {}, untouched {}",
            i + 1,
            key.1,
            key.2,
            key.2 as f64 / (1 << 20) as f64,
            class.name(),
            mb(*bytes),
            s.counted(0),
            pct(s.read_by(3, 0)),
            pct(s.read_by(0, 0)),
            pct(s.share(s.written_only, 0)),
            pct(s.share(s.expired, 0)),
        );
    }
    let mut code: Vec<(Who, [u64; 2])> = sites.into_iter().collect();
    code.sort_by_key(|(w, n)| (std::cmp::Reverse(n[0] + n[1]), format!("{w:?}")));
    let name = |w: &Who| match *w {
        Who::Title(m, offset) => format!("{}+{offset:#x}", module_name(m)),
        Who::Ours(offset) => format!("our executable+{offset:#x}"),
        Who::Other(m) => format!("no title or runtime frame (first in {})", module_name(m)),
    };
    for (kind, ours) in [("title code", false), ("our code", true)] {
        let lines: Vec<String> = code
            .iter()
            .filter(|(w, _)| matches!(w, Who::Ours(_)) == ours)
            .take(10)
            .map(|(w, n)| format!("{} ({} reads, {} writes)", name(w), n[0], n[1]))
            .collect();
        if !lines.is_empty() {
            tracing::info!("copied back, first accesses by {kind}: {}", lines.join("; "));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READONLY, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };

    /// The title's protection decides the class; a heap's properties win
    /// inside it; nothing recorded is "not recorded".
    #[test]
    fn memory_classes_follow_what_the_title_asked_for() {
        let xmem = |protect| Some(Origin::Xmem { protect, kind: 0x3000, flags: 3 });
        assert_eq!(mem_of(xmem(0x404)), Mem::WriteCombine);
        assert_eq!(mem_of(xmem(0x204)), Mem::Uncached);
        assert_eq!(mem_of(xmem(0x04)), Mem::Cached);
        // Console GPU bits above the host's do not change it.
        assert_eq!(mem_of(xmem(0x2_0004)), Mem::Cached);
        assert_eq!(mem_of(Some(Origin::Heap { kind: 1, cpu_pages: 0 })), Mem::DefaultHeap);
        assert_eq!(mem_of(Some(Origin::Heap { kind: 2, cpu_pages: 0 })), Mem::WriteCombine);
        assert_eq!(mem_of(Some(Origin::Heap { kind: 3, cpu_pages: 0 })), Mem::Cached);
        assert_eq!(mem_of(Some(Origin::Heap { kind: 4, cpu_pages: 2 })), Mem::WriteCombine);
        assert_eq!(mem_of(None), Mem::Unknown);
        // The innermost region answers: a commit inside a reservation.
        let mut map = BTreeMap::new();
        map.insert(0x1000_0000, (0x2000_0000, Origin::Xmem { protect: 0x404, kind: 0x2000, flags: 0 }));
        map.insert(0x1800_0000, (0x1810_0000, Origin::Xmem { protect: 0x04, kind: 0x1000, flags: 0 }));
        assert_eq!(mem_of(origin_in(&map, 0x1000_0000)), Mem::WriteCombine);
        assert_eq!(mem_of(origin_in(&map, 0x1800_0010)), Mem::Cached);
        // Past the inner one, the outer one again.
        assert_eq!(mem_of(origin_in(&map, 0x1810_0000)), Mem::WriteCombine);
        assert_eq!(origin_in(&map, 0x2000_0000), None);
        assert_eq!(origin_in(&map, 0xfff_ffff), None);
    }

    /// Of the runs written, only the bytes that differ from what was read
    /// count as changed.
    #[test]
    fn changed_bytes_are_counted_exactly() {
        let read = vec![7u8; 256];
        let mut merged = read.clone();
        merged[3] = 1;
        merged[64] = 2;
        merged[65] = 7; // the same byte
        merged[200] = 9; // outside every run: not counted
        assert_eq!(counts(&merged, &read, &[(0, 128)]), (128, 2));
        assert_eq!(counts(&merged, &read, &[(0, 64), (192, 64)]), (128, 2));
        assert_eq!(counts(&merged, &read, &[]), (0, 0));
        // Eight at a time as one at a time, every byte value against every
        // position.
        let mut seed = 0x1234_5678u64;
        for len in [0usize, 1, 7, 8, 9, 63, 64, 1000] {
            let a: Vec<u8> = (0..len)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (seed >> 56) as u8
                })
                .collect();
            for flip in [0x00u8, 0x01, 0x7f, 0x80, 0xff] {
                let b: Vec<u8> = a.iter().enumerate().map(|(i, &v)| if i % 3 == 0 { v ^ flip } else { v }).collect();
                let slow = a.iter().zip(&b).filter(|(x, y)| x != y).count() as u64;
                assert_eq!(differing(&a, &b), slow, "{len} {flip:#x}");
            }
        }
    }

    /// The echo counts what we wrote and the refresh found unchanged; what
    /// the title changed since is apart; records cut by a refresh's range
    /// are dropped, those outside it kept.
    #[test]
    fn the_echo_tells_our_bytes_from_the_titles() {
        let mut echo = BTreeMap::new();
        let base = 0x7000_0000usize;
        let ours = vec![5u8; 4096];
        record(&mut echo, base + 100, &ours[..1000], 1);
        record(&mut echo, base + 5000, &ours[..500], 1);
        record(&mut echo, base + BLOCK + 10, &ours[..10], 1);
        // The refresh holds our first run as written, the second changed.
        let mut copy = vec![0u8; 8192];
        copy[100..1100].copy_from_slice(&ours[..1000]);
        copy[5000..5500].copy_from_slice(&ours[..500]);
        copy[5200] = 6;
        assert_eq!(compare(&mut echo, base, &copy), (1000, 500));
        // Done with; the next block's record stays.
        assert_eq!(compare(&mut echo, base, &copy), (0, 0));
        assert!(echo.contains_key(&((base + BLOCK) / BLOCK)));
        // Cut by the range: dropped, not counted.
        assert_eq!(compare(&mut echo, base + BLOCK + 15, &[0u8; 100]), (0, 0));
        assert!(echo.is_empty());
        // A later write over a record replaces it.
        record(&mut echo, base, &ours[..100], 1);
        record(&mut echo, base + 50, &[9u8; 100], 2);
        let mut copy = vec![0u8; 200];
        copy[..100].copy_from_slice(&ours[..100]);
        copy[50..150].copy_from_slice(&[9u8; 100]);
        assert_eq!(compare(&mut echo, base, &copy), (100, 0));
        assert_ne!(hash(&[0u8; 64]), hash(&[0u8; 65]));
        assert_ne!(hash(&[1, 2, 3]), hash(&[1, 2, 4]));
    }

    /// The title's images by the loader's names, our executable, and the
    /// rest (stepped over).
    #[test]
    fn modules_are_told_apart_by_name() {
        assert_eq!(kind_of(false, "victory-image-b99f876b74d4a77f.dll"), Kind::Title);
        assert_eq!(kind_of(false, "Victory-Image-2d3fbea0ca5034e7-p1234abcd.dll"), Kind::Title);
        assert_eq!(kind_of(true, "victory.exe"), Kind::Ours);
        for other in ["ntdll.dll", "VCRUNTIME140.dll", "D3D12Core.dll", "dstorage.dll", "nvwgf2umx.dll"] {
            assert_eq!(kind_of(false, other), Kind::System, "{other}");
        }
    }

    /// One in n draws samples, about as often as asked.
    #[test]
    fn sampling_takes_one_in_n() {
        assert!((0..100).all(|r| sampled(r, 1)));
        let hits = (0..80_000).filter(|_| sampled(next_random(), 8)).count();
        assert!((9_000..11_000).contains(&hits), "{hits}");
    }

    fn class() -> Class {
        Class { src: Src::Buffer, mem: Mem::WriteCombine, view: View::Long }
    }

    /// The trap's paths on plain pages: a read ends a sample, a write is
    /// followed to the read after it, a kernel call of ours goes through
    /// an armed block without counting, our next copy-back ends a sample
    /// untouched, the guards' protection is kept for later, a system call
    /// ends one, and a block written over and over ends as written only.
    #[test]
    fn the_trap_tells_reads_writes_and_our_own_accesses() {
        const N: usize = 8;
        // SAFETY: a plain allocation of eight blocks (64 KiB-aligned, as
        // every allocation is), freed at the end.
        let base = unsafe { VirtualAlloc(std::ptr::null(), N * BLOCK, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0);
        assert!(base.is_multiple_of(BLOCK));
        lock(&TEST_RANGES).push((base, N * BLOCK));
        TEST_TITLE.store(true, Relaxed);
        let at = |i: usize| base + i * BLOCK;
        let key = |i: usize| (Src::Buffer, at(i), BLOCK);
        let arm = |i: usize| assert!(trap().arm(&[at(i) / BLOCK], class(), key(i), 100, 0));
        let shares = |i: usize| trap().ranges.get(&key(i)).copied().unwrap_or_default();
        let p = |i: usize| at(i) as *mut u32;
        // SAFETY: our own committed blocks, here and in each access below;
        // the handler opens the armed ones.
        unsafe { p(0).write_volatile(7) };

        // A read.
        arm(0);
        // SAFETY: as above.
        assert_eq!(unsafe { p(0).read_volatile() }, 7);
        assert_eq!(shares(0).read[0], [1, 100]);
        assert_eq!(protection_of(at(0) / BLOCK), Some(PAGE_READWRITE));

        // A write, then a read: read after a write.
        arm(1);
        // SAFETY: as above; the write is stepped over.
        unsafe { p(1).write_volatile(3) };
        assert!(trap().blocks.contains_key(&(at(1) / BLOCK)), "armed again after the step");
        // SAFETY: as above.
        assert_eq!(unsafe { p(1).read_volatile() }, 3);
        let s = shares(1);
        assert_eq!((s.read[0], s.read_after_write), ([1, 100], [1, 100]));

        // A kernel read of ours through an armed block: not counted.
        // SAFETY: as above.
        unsafe { p(2).write_volatile(11) };
        arm(2);
        let got = std::cell::Cell::new([0u8; 4]);
        assert!(around(&[(at(2), 4)], || {
            let mut bytes = [0u8; 4];
            let ok = crate::host::read_into(at(2) as *const u8, &mut bytes);
            got.set(bytes);
            ok
        }));
        let got = got.get();
        assert_eq!(u32::from_le_bytes(got), 11);
        assert!(trap().blocks.contains_key(&(at(2) / BLOCK)));
        assert_eq!(shares(2).counted(0), 0);
        // Our next copy-back, and our own copy in place: the sample goes on,
        // counting our write, and stays armed.
        assert!(trap().rewrote(at(2) / BLOCK, 50, 3));
        ours(at(2), 8, || {
            // SAFETY: as above; opened for us.
            unsafe { p(2).add(1).write_volatile(12) };
        });
        assert!(trap().blocks.contains_key(&(at(2) / BLOCK)));
        assert_eq!(shares(2).counted(0), 0);
        // The title's read, counted from our last write (the presents
        // counter of a test stays 0, so in the first bucket).
        // SAFETY: as above.
        assert_eq!(unsafe { p(2).read_volatile() }, 11);
        let s = shares(2);
        assert_eq!(s.read[0], [1, 150]);
        assert_eq!(s.counted(0), 1);

        // The guards make the block read-only while it is armed: it stays
        // inaccessible and is read-only once the read went through.
        arm(3);
        assert!(protect(at(3), BLOCK, PAGE_READONLY));
        assert_eq!(protection_of(at(3) / BLOCK).map(|p| p & 0xff), Some(PAGE_NOACCESS));
        // SAFETY: as above.
        let _ = unsafe { p(3).read_volatile() };
        assert_eq!(protection_of(at(3) / BLOCK), Some(PAGE_READONLY));
        assert!(protect(at(3), BLOCK, PAGE_READWRITE));

        // A system call is handed it.
        arm(4);
        system(at(4) + 100, 10);
        assert_eq!(shares(4).system, [1, 100]);
        assert_eq!(protection_of(at(4) / BLOCK), Some(PAGE_READWRITE));

        // Written over and over: written only.
        arm(5);
        for i in 0..(WRITES_FOLLOWED + 4) {
            // SAFETY: as above.
            unsafe { p(5).add(i as usize).write_volatile(i) };
        }
        assert_eq!(shares(5).written_only, [1, 100]);
        assert!(!trap().blocks.contains_key(&(at(5) / BLOCK)));

        // Two addresses of one sample (here two blocks): an access through
        // the second ends it and opens both.
        assert!(trap().arm(&[at(6) / BLOCK, at(7) / BLOCK], class(), key(6), 100, 0));
        // SAFETY: as above.
        let _ = unsafe { p(7).read_volatile() };
        assert_eq!(shares(6).read[0], [1, 100]);
        assert_eq!(protection_of(at(6) / BLOCK), Some(PAGE_READWRITE));

        lock(&TEST_RANGES).retain(|r| r.0 != base);
        // SAFETY: the allocation made above.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    /// Four threads read and write the eight blocks at `base` while another
    /// arms them in pairs (as a block and its other address), ends their
    /// samples (as a system call, a remap), changes their protection (as
    /// the guards do), notes our writes again and writes them in place (as
    /// our read-backs do), and another copies them through the kernel (as
    /// our refreshes and copy-backs do), each copy whole. With `guarded`
    /// the blocks are view memory under `crate::watch`'s guards, which a
    /// fifth thread puts back again and again (as refreshes do): writes
    /// then fault on read-only blocks too, the guards' handler opens them,
    /// and the two handlers meet. A fault passed on ends the test process.
    fn stress(base: usize, guarded: bool) {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        const N: usize = 8;
        lock(&TEST_RANGES).push((base, N * BLOCK));
        TEST_TITLE.store(true, Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        let random = |seed: &mut u64| {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            *seed
        };
        let mut threads = Vec::new();
        for t in 0..4u64 {
            let stop = stop.clone();
            threads.push(std::thread::spawn(move || {
                let mut seed = 0x9e37_79b9_7f4a_7c15 ^ (t + 1);
                let mut n = 0u64;
                while !stop.load(Relaxed) {
                    let r = random(&mut seed);
                    let at = base + (r as usize % N) * BLOCK + ((r >> 20) as usize % (BLOCK / 4)) * 4;
                    // SAFETY: our own committed blocks; the handlers open
                    // the armed and the guarded ones.
                    unsafe {
                        if r & 1 == 0 {
                            n += u64::from((at as *const u32).read_volatile());
                        } else {
                            (at as *mut u32).write_volatile(r as u32);
                        }
                    }
                }
                n
            }));
        }
        {
            let stop = stop.clone();
            threads.push(std::thread::spawn(move || {
                let mut seed = 0x1234_5678_9abc_def1u64;
                while !stop.load(Relaxed) {
                    let r = random(&mut seed);
                    let at = base + (r as usize % N) * BLOCK + ((r >> 24) as usize % 64) * 512;
                    let mut bytes = [0u8; 4096];
                    if r & 2 == 0 || guarded {
                        // (A kernel write into a guarded block goes through
                        // `watch::opened`, not tested here.)
                        assert!(around(&[(at, 4096)], || crate::host::read_into(at as *const u8, &mut bytes)), "a kernel read failed");
                    } else {
                        let bytes = [7u8; 256];
                        assert!(
                            around(&[(at, 256)], || crate::host::write_mapped(at as *mut u8, bytes.as_ptr(), 256)),
                            "a kernel write failed"
                        );
                    }
                }
                0
            }));
        }
        if guarded {
            let stop = stop.clone();
            threads.push(std::thread::spawn(move || {
                while !stop.load(Relaxed) {
                    let _ = crate::watch::guard_for_test(base, base + N * BLOCK);
                    std::thread::yield_now();
                }
                0
            }));
        }
        let mut seed = 0x0f0f_1234_5555_aaaau64 ^ u64::from(guarded);
        let started = std::time::Instant::now();
        let mut armed = 0;
        while started.elapsed() < std::time::Duration::from_millis(1500) {
            let r = random(&mut seed);
            let block = base / BLOCK + (r as usize % (N / 2)) * 2;
            match r >> 60 {
                0..=7 => {
                    armed += u64::from(trap().arm(&[block, block + 1], class(), (Src::Buffer, base, N * BLOCK), 8, 0));
                }
                8..=9 => system(block * BLOCK + 64, 16),
                10 => gone(block * BLOCK, BLOCK),
                11 if !guarded => {
                    let _ = protect((block + (r as usize >> 8 & 1)) * BLOCK, BLOCK, PAGE_READWRITE);
                }
                11..=12 => {
                    let _ = trap().rewrote(block, 8, 0);
                }
                _ if guarded => {}
                _ => ours(block * BLOCK, 256, || {
                    // SAFETY: as above; opened for us.
                    unsafe { ((block * BLOCK) as *mut u32).write_volatile(5) };
                }),
            }
            std::thread::yield_now();
        }
        stop.store(true, Relaxed);
        for t in threads {
            t.join().expect("a thread of the test panicked");
        }
        gone(base, N * BLOCK);
        assert!(armed > 100, "only {armed} samples armed");
        for b in 0..N {
            let p = protection_of(base / BLOCK + b).map(|p| p & 0xff);
            assert!(p.is_some_and(|p| p != PAGE_NOACCESS), "block {b} left closed: {p:?}");
        }
        lock(&TEST_RANGES).retain(|r| r.0 != base);
    }

    /// No fault escapes on private memory.
    #[test]
    fn no_fault_escapes_while_blocks_are_armed_and_opened_on_other_threads() {
        const N: usize = 8;
        // SAFETY: a plain allocation of eight blocks, freed at the end.
        let base = unsafe { VirtualAlloc(std::ptr::null(), N * BLOCK, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0);
        stress(base, false);
        // SAFETY: the allocation made above.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    /// No fault escapes on guarded view memory, where the guards' handler
    /// and the trap's take turns (run speed-s2-census lost the title to two
    /// write faults passed on between them).
    #[test]
    fn no_fault_escapes_where_the_guards_take_writes_too() {
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, UnmapViewOfFile};
        const N: usize = 8;
        // SAFETY: a pagefile section of eight blocks, mapped read-write.
        let view = unsafe {
            let section = CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, (N * BLOCK) as u32, std::ptr::null());
            assert!(!section.is_null());
            MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, N * BLOCK).Value as usize
        };
        assert_ne!(view, 0);
        stress(view, true);
        // The guards forget the view before it goes (`crate::watch`'s tests).
        crate::watch::title_memory_remapped(view, N * BLOCK);
        // SAFETY: our view.
        unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view as *mut _ }) };
    }
}
