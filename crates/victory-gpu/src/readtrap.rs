//! Whether the title's CPU touches title memory the host GPU writes but we
//! never copy back (diagnostics builds, `VICTORY_READ_TRAP=1`, off by
//! default).
//!
//! What the host GPU renders or writes into a texture stays on the host:
//! title memory keeps the bytes it had (`crate::texture::host_written`, and
//! render targets and unordered-access textures, whose host copies are
//! never read back). On the console the CPU sees GPU writes in the same
//! memory. A title that reads such a texture with its CPU (a water mask or
//! a wave map sampled for buoyancy, say) reads old bytes here.
//!
//! With the switch, the first time a texture is written by the host GPU
//! the 4 KiB pages wholly inside its title memory are made inaccessible.
//! The first access to them from any thread faults; our vectored handler
//! gives the pages their protection back and notes the access (address,
//! read or write, the instruction's module and offset, the thread, the
//! texture's description and how the GPU wrote it), so each texture costs
//! one fault. Accesses by our own code are noted too, and told apart by
//! their module.
//!
//! Ranges can also be watched again after each access
//! ([`watch_range`]): the access completes under a single step, after which
//! the pages are made inaccessible again. `crate::peek` uses this for the
//! ranges a peeked program writes (a GPU result the title reads back), up to
//! [`RANGE_HITS`] noted accesses per range; ranges in pages armed already
//! (a ring of results) join those pages' list.
//!
//! Noted accesses are logged later, outside the handler ([`flush`]): the
//! handler only takes this module's locks and pushes to a vector.
//!
//! shortcut: a range whose pages another guard (`crate::watch`, read-only
//! blocks) protects after us is no longer watched; a system call that reads
//! or writes the pages fails instead of faulting while they are protected
//! (none is expected for render targets).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const PAGE: usize = 4096;
/// Noted accesses per watched-again byte range.
const RANGE_HITS: u32 = 64;
/// Faults in all watched-again ranges, then none is watched again.
const ALL_FAULTS: u64 = 200_000;
/// The most byte ranges one watched-again set of pages keeps.
const KEPT: usize = 16;
/// Textures larger than this (bytes of title memory) are not armed.
const TEXTURE_MOST: u64 = 8 << 20;

/// Whether the switch is on.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_READ_TRAP").is_some_and(|v| v == "1"))
}

struct Range {
    /// The protected pages.
    pages: (usize, usize),
    /// The bytes that matter, each with what they are and its noted
    /// accesses (accesses elsewhere in the pages are counted, not noted).
    bytes: Vec<((usize, usize), String, u32)>,
    /// Protection to give back.
    old: u32,
    /// Watched again after each access.
    again: bool,
    /// Accesses to the pages outside `bytes`.
    beside: u64,
}

struct Hit {
    at: usize,
    write: bool,
    rip: usize,
    thread: u32,
    what: String,
    frame: u64,
}

static RANGES: Mutex<Vec<Range>> = Mutex::new(Vec::new());
static HITS: Mutex<Vec<Hit>> = Mutex::new(Vec::new());
static PENDING: AtomicBool = AtomicBool::new(false);
static FAULTS: AtomicU64 = AtomicU64::new(0);
/// Textures armed once already (by resource).
static ARMED: Mutex<Option<std::collections::HashSet<usize>>> = Mutex::new(None);

std::thread_local! {
    /// The pages to protect again after this thread's single step.
    static STEP: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
    /// This thread's accesses are not noted ([`quiet`]).
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with this thread's accesses to armed pages not noted (the
/// diagnostics' own reads of what they watch).
pub(crate) fn quiet<R>(f: impl FnOnce() -> R) -> R {
    QUIET.with(|q| q.set(true));
    let r = f();
    QUIET.with(|q| q.set(false));
    r
}

fn protect(pages: (usize, usize), protection: u32) -> Option<u32> {
    use windows_sys::Win32::System::Memory::VirtualProtect;
    let mut old = 0u32;
    // SAFETY: changes the protection of committed title pages only; the
    // handler gives it back on an access.
    let ok = unsafe { VirtualProtect(pages.0 as *const _, pages.1 - pages.0, protection, &mut old) };
    (ok != 0).then_some(old)
}

/// Makes the pages of `[address, address + len)` inaccessible; `whole`:
/// only the pages wholly inside it, else every page it touches.
fn arm(address: usize, len: usize, whole: bool, what: String, again: bool) {
    use windows_sys::Win32::System::Memory::PAGE_NOACCESS;
    install();
    let pages = if whole {
        (address.next_multiple_of(PAGE), (address + len) / PAGE * PAGE)
    } else {
        (address / PAGE * PAGE, (address + len).next_multiple_of(PAGE))
    };
    if pages.0 >= pages.1 || !crate::texture::committed(pages.0 as *const u8, pages.1 - pages.0) {
        return;
    }
    let bytes = (address, address + len);
    let mut ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = ranges.iter_mut().find(|r| r.pages.0 < pages.1 && pages.0 < r.pages.1) {
        // Pages armed already: a range watched again takes these bytes too
        // (a ring of results in the same pages), the newest kept.
        if again && r.again && r.pages.0 <= bytes.0 && bytes.1 <= r.pages.1 {
            r.bytes.retain(|b| b.0 != bytes);
            if r.bytes.len() >= KEPT {
                r.bytes.remove(0);
            }
            r.bytes.push((bytes, what, 0));
        }
        return;
    }
    if let Some(old) = protect(pages, PAGE_NOACCESS) {
        ranges.push(Range { pages, bytes: vec![(bytes, what, 0)], old, again, beside: 0 });
    }
}

/// The host GPU writes texture `resource` (`how`: a render target, depth,
/// unordered access, a copy): its title memory is armed, once.
pub(crate) fn written(resource: crate::object::This, how: &str) {
    if !on() || resource.is_null() {
        return;
    }
    flush();
    {
        let mut armed = ARMED.lock().unwrap_or_else(|e| e.into_inner());
        if !armed.get_or_insert_with(Default::default).insert(resource as usize) {
            return;
        }
    }
    let Some((memory, desc)) = crate::resource::texture_memory(resource) else {
        return;
    };
    let Some(size) = crate::resource::texture_layout(&desc).map(|t| t.size) else {
        return;
    };
    // The frame's big targets (screen-sized, often sharing memory with
    // others in the title's pools) are left alone: what a CPU would read
    // back is small (a mask, a wave or height map, a metering target).
    if size > TEXTURE_MOST {
        return;
    }
    let what = format!("texture {resource:?} {how} at frame {} {desc:?}", crate::queue::presented());
    arm(memory as usize, size as usize, true, what, false);
}

/// The title released `resource`: one made later at its address is armed
/// anew.
pub(crate) fn forget(resource: usize) {
    if let Some(armed) = ARMED.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        armed.remove(&resource);
    }
}

/// Watches `[address, address + len)` again after each access (a GPU
/// result the title reads back): every page it touches.
pub(crate) fn watch_range(address: u64, len: u64, what: String) {
    if !on() || FAULTS.load(Ordering::Relaxed) >= ALL_FAULTS {
        return;
    }
    arm(address as usize, len as usize, false, what, true);
}

/// Whether `at` is committed memory that allows a read (`write`: a write)
/// now.
fn allows(at: usize, write: bool) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_READONLY,
        PAGE_READWRITE, VirtualQuery,
    };
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
    if n == 0 || info.State != MEM_COMMIT || info.Protect & PAGE_GUARD != 0 {
        return false;
    }
    let p = info.Protect & 0xff;
    if write {
        p == PAGE_READWRITE || p == PAGE_EXECUTE_READWRITE
    } else {
        matches!(p, PAGE_READONLY | PAGE_READWRITE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE)
    }
}

/// Where code at `rip` is: `module+offset`.
fn locate(rip: usize) -> String {
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
        GetModuleHandleExW,
    };
    let mut module: HMODULE = std::ptr::null_mut();
    // SAFETY: looks up the module holding `rip`; no reference taken.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            rip as *const u16,
            &mut module,
        )
    };
    if found == 0 {
        return format!("{rip:#x}");
    }
    let mut path = [0u16; 260];
    // SAFETY: a loaded module; the buffer's length is passed.
    let n = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) };
    let path = String::from_utf16_lossy(&path[..n as usize]);
    let name = path.rsplit('\\').next().unwrap_or(&path).to_owned();
    format!("{name}+{:#x}", rip - module as usize)
}

/// Logs the accesses noted since the last call.
pub(crate) fn flush() {
    if !PENDING.swap(false, Ordering::Relaxed) {
        return;
    }
    let hits = std::mem::take(&mut *HITS.lock().unwrap_or_else(|e| e.into_inner()));
    for h in hits {
        tracing::info!(
            "read trap: {} at {:#x} by {} on thread {} (frame {}, now {}): {}",
            if h.write { "write" } else { "read" },
            h.at,
            locate(h.rip),
            h.thread,
            h.frame,
            crate::queue::presented(),
            h.what
        );
    }
}

/// Registers the handler, once.
fn install() {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, EXCEPTION_SINGLE_STEP, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
    };
    use windows_sys::Win32::System::Memory::PAGE_NOACCESS;
    const TRAP_FLAG: u32 = 0x100;
    unsafe extern "system" fn on_fault(info: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system passes the exception being dispatched and the
        // faulting thread's context.
        let (r, context) = unsafe { (&*(*info).ExceptionRecord, &mut *(*info).ContextRecord) };
        if r.ExceptionCode == EXCEPTION_SINGLE_STEP as NTSTATUS {
            let Some(pages) = STEP.with(|s| s.take()) else {
                return EXCEPTION_CONTINUE_SEARCH;
            };
            context.EFlags &= !TRAP_FLAG;
            let ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
            if ranges.iter().any(|r| r.pages == pages) {
                let _ = protect(pages, PAGE_NOACCESS);
            }
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        if r.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS || r.NumberParameters < 2 {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let at = r.ExceptionInformation[1];
        let mut ranges = RANGES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(i) = ranges.iter().position(|g| g.pages.0 <= at && at < g.pages.1) else {
            // Armed when this thread faulted, opened since by another
            // thread's access (a range spent and let go, or one stepping):
            // the access goes through now. (Run water-peek-2 stopped on
            // such a read, 200 s in: the title took it as its own fault.)
            return if allows(at, r.ExceptionInformation[0] == 1) {
                EXCEPTION_CONTINUE_EXECUTION
            } else {
                EXCEPTION_CONTINUE_SEARCH
            };
        };
        let g = &mut ranges[i];
        if protect(g.pages, g.old).is_none() {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let quiet = QUIET.with(|q| q.get());
        let again = g.again;
        let noted = match g.bytes.iter_mut().find(|b| b.0.0 <= at && at < b.0.1) {
            Some(b) if !quiet => {
                b.2 += 1;
                (!again || b.2 <= RANGE_HITS).then(|| if again { format!("{} (access {})", b.1, b.2) } else { b.1.clone() })
            }
            Some(_) => None,
            None => {
                g.beside += 1;
                None
            }
        };
        if let Some(what) = noted {
            // SAFETY: a plain query of the calling thread.
            let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
            HITS.lock().unwrap_or_else(|e| e.into_inner()).push(Hit {
                at,
                write: r.ExceptionInformation[0] == 1,
                rip: context.Rip as usize,
                thread,
                what,
                frame: crate::queue::presented(),
            });
            PENDING.store(true, Ordering::Relaxed);
        }
        let faults = FAULTS.fetch_add(1, Ordering::Relaxed) + 1;
        let spent = g.bytes.iter().all(|b| b.2 > RANGE_HITS);
        if again && !spent && faults < ALL_FAULTS {
            // Watched again once this access is done.
            STEP.with(|s| s.set(Some(g.pages)));
            context.EFlags |= TRAP_FLAG;
        } else {
            ranges.swap_remove(i);
        }
        EXCEPTION_CONTINUE_EXECUTION
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: the handler only takes this module's locks and changes the
    // protection of pages it armed.
    ONCE.call_once(|| unsafe {
        AddVectoredExceptionHandler(1, Some(on_fault));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};

    /// An armed range faults once, is noted and opened; a range watched
    /// again is noted at every access and stays armed between them.
    #[test]
    fn accesses_to_armed_pages_are_noted_and_go_through() {
        // SAFETY: plain allocation of four pages, freed at the end.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 4 * PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0);
        let p = base as *mut u32;
        // SAFETY: our own committed pages.
        unsafe { p.write_volatile(7) };
        arm(base, 2 * PAGE, true, "once".into(), false);
        // SAFETY: as above; the handler opens the pages.
        assert_eq!(unsafe { p.read_volatile() }, 7);
        // SAFETY: as above, now open.
        assert_eq!(unsafe { p.read_volatile() }, 7);
        let q = (base + 2 * PAGE + 16) as *mut u32;
        arm(base + 2 * PAGE + 16, 64, false, "again".into(), true);
        for i in 0..3u32 {
            // SAFETY: our pages; each access faults and is stepped over.
            unsafe { q.write_volatile(i) };
        }
        // SAFETY: as above.
        assert_eq!(unsafe { q.read_volatile() }, 2);
        // Still armed between accesses.
        assert!(RANGES.lock().unwrap().iter().any(|r| r.pages.0 == base + 2 * PAGE));
        let hits = std::mem::take(&mut *HITS.lock().unwrap());
        let once: Vec<_> = hits.iter().filter(|h| h.what == "once").collect();
        assert_eq!(once.len(), 1);
        assert!(!once[0].write);
        let again: Vec<_> = hits.iter().filter(|h| h.what.starts_with("again")).collect();
        assert_eq!(again.len(), 4, "three writes and one read");
        assert!(again[..3].iter().all(|h| h.write));
        RANGES.lock().unwrap().retain(|r| r.pages.0 != base + 2 * PAGE);
        let _ = protect((base, base + 4 * PAGE), PAGE_READWRITE);
        // SAFETY: the allocation made above.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }
}
