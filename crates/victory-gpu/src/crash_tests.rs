//! For the test binary only: an exception nobody handles (an access
//! violation, most likely, the guards' handler having passed it on) is
//! printed before the process dies, with the faulting address, the access
//! and what lies at the address, the thread (libtest names each test's
//! thread after the test) and a backtrace. Without it a crash of the tests
//! says only `exit code: 0xc0000005`, and not which of 160 tests ran.

use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, SetUnhandledExceptionFilter};

/// Run by the C runtime before `main`, as its constructors are.
#[used]
#[unsafe(link_section = ".CRT$XCU")]
static INSTALL: extern "C" fn() = install;

extern "C" fn install() {
    // SAFETY: registers a filter that only reads the exception it is given.
    unsafe { SetUnhandledExceptionFilter(Some(report)) };
}

unsafe extern "system" fn report(info: *const EXCEPTION_POINTERS) -> i32 {
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
    // SAFETY: the system passes the exception being dispatched.
    let r = unsafe { &*(*info).ExceptionRecord };
    let access = if r.ExceptionCode == EXCEPTION_ACCESS_VIOLATION && r.NumberParameters >= 2 {
        let p = r.ExceptionInformation;
        let kind = ["read", "write"].get(p[0]).copied().unwrap_or("execute");
        format!(" ({kind} of {:#x}: {})", p[1], what_is_at(p[1]))
    } else {
        String::new()
    };
    let thread = std::thread::current();
    // Straight to the handle: `eprintln!` on a test's thread goes to the
    // output libtest captures, which a dying process never prints.
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "\nunhandled exception {:#010x} at {}{access} on thread {:?}\n{}",
        r.ExceptionCode as u32,
        module_of(r.ExceptionAddress as usize),
        thread.name().unwrap_or("?"),
        std::backtrace::Backtrace::force_capture()
    );
    EXCEPTION_CONTINUE_SEARCH
}

/// `module+offset` for code at `at` (a driver's code has no symbols the
/// backtrace could name), or the bare address.
fn module_of(at: usize) -> String {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    let mut module = std::ptr::null_mut();
    // SAFETY: looks up the module holding `at`; no reference is taken.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            at as *const u16,
            &mut module,
        )
    };
    if found == 0 {
        return format!("{at:#x}");
    }
    let mut path = [0u16; 260];
    // SAFETY: a loaded module; the buffer's length is passed.
    let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) };
    let path = String::from_utf16_lossy(&path[..len as usize]);
    let name = path.rsplit('\\').next().unwrap_or(&path);
    format!("{name}+{:#x}", at - module as usize)
}

/// The state and protection of the memory at `at`, as `VirtualQuery` gives
/// them (state 0x10000 free, 0x2000 reserved, 0x1000 committed; protection
/// 0x2 read-only, 0x4 read-write).
fn what_is_at(at: usize) -> String {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
    if n == 0 {
        return "outside the address space".into();
    }
    format!(
        "state {:#x}, protection {:#x}, type {:#x}, region {:p}+{:#x}",
        info.State, info.Protect, info.Type, info.BaseAddress, info.RegionSize
    )
}
