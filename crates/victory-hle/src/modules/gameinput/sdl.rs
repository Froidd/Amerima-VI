//! Gamepads through SDL3 (`VICTORY_GAMEPADS=sdl`): every pad SDL knows, Xbox,
//! PlayStation (DualShock 4, DualSense), Nintendo Switch, and generic ones with
//! SDL's own button layouts, read into the title's four pad slots in the
//! order SDL lists them. SDL itself also reads XInput's pads, so with this on
//! no pad comes from XInput or from [`super::playstation`]: one source, no pad
//! twice.
//!
//! `SDL3.dll` is loaded at run time (no build dependency): from
//! `VICTORY_SDL_DIR` (`Play-VIctory.cmd` sets it to `sdl3\` beside it when that
//! holds the DLL; `tools\get-sdl3.ps1` puts it there), else as Windows finds
//! it. Without it the pads come from XInput as before, with a warning.
//!
//! The SDL 3 C API (`SDL_gamepad.h`): `SDL_Init(SDL_INIT_GAMEPAD)`,
//! `SDL_GetGamepads`, `SDL_OpenGamepad`, `SDL_GetGamepadButton`,
//! `SDL_GetGamepadAxis`, `SDL_RumbleGamepad`, with `SDL_PumpEvents` and
//! `SDL_UpdateGamepads` before each read.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::{Mutex, OnceLock};

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PADS, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

/// Whether the pads come from SDL3 (`VICTORY_GAMEPADS=sdl`).
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("VICTORY_GAMEPADS").is_ok_and(|v| v.trim().eq_ignore_ascii_case("sdl")) && sdl().is_some()
    })
}

const SDL_INIT_GAMEPAD: u32 = 0x0000_2000;

// `SDL_GamepadButton`.
const SOUTH: c_int = 0;
const EAST: c_int = 1;
const WEST: c_int = 2;
const NORTH: c_int = 3;
const BACK: c_int = 4;
const START: c_int = 6;
const STICK_LEFT: c_int = 7;
const STICK_RIGHT: c_int = 8;
const SHOULDER_LEFT: c_int = 9;
const SHOULDER_RIGHT: c_int = 10;
const DPAD_UP: c_int = 11;
const DPAD_DOWN: c_int = 12;
const DPAD_LEFT: c_int = 13;
const DPAD_RIGHT: c_int = 14;

// `SDL_GamepadAxis`.
const LEFT_X: c_int = 0;
const LEFT_Y: c_int = 1;
const RIGHT_X: c_int = 2;
const RIGHT_Y: c_int = 3;
const LEFT_TRIGGER: c_int = 4;
const RIGHT_TRIGGER: c_int = 5;

/// SDL's buttons and the title's.
const BUTTONS: [(c_int, u32); 14] = [
    (SOUTH, A),
    (EAST, B),
    (WEST, X),
    (NORTH, Y),
    (BACK, VIEW),
    (START, MENU),
    (STICK_LEFT, LEFT_STICK),
    (STICK_RIGHT, RIGHT_STICK),
    (SHOULDER_LEFT, LEFT_SHOULDER),
    (SHOULDER_RIGHT, RIGHT_SHOULDER),
    (DPAD_UP, UP),
    (DPAD_DOWN, DOWN),
    (DPAD_LEFT, LEFT),
    (DPAD_RIGHT, RIGHT),
];

type Gamepad = c_void;

/// The functions of `SDL3.dll` this reads.
struct Sdl {
    pump_events: unsafe extern "C" fn(),
    update_gamepads: unsafe extern "C" fn(),
    get_gamepads: unsafe extern "C" fn(*mut c_int) -> *mut u32,
    open_gamepad: unsafe extern "C" fn(u32) -> *mut Gamepad,
    close_gamepad: unsafe extern "C" fn(*mut Gamepad),
    gamepad_connected: unsafe extern "C" fn(*mut Gamepad) -> bool,
    get_button: unsafe extern "C" fn(*mut Gamepad, c_int) -> bool,
    get_axis: unsafe extern "C" fn(*mut Gamepad, c_int) -> i16,
    rumble: unsafe extern "C" fn(*mut Gamepad, u16, u16, u32) -> bool,
    get_name: unsafe extern "C" fn(*mut Gamepad) -> *const c_char,
    free: unsafe extern "C" fn(*mut c_void),
}

// SAFETY: plain function addresses; SDL locks its joystick state itself.
unsafe impl Send for Sdl {}
// SAFETY: as above.
unsafe impl Sync for Sdl {}

/// The pads open now, by slot: SDL's id for the pad, and its handle.
struct Open([Option<(u32, usize)>; PADS]);

static OPEN: Mutex<Open> = Mutex::new(Open([None; PADS]));

fn lock() -> std::sync::MutexGuard<'static, Open> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// SDL3, loaded and its gamepads started, once; `None` (said once) without it.
fn sdl() -> Option<&'static Sdl> {
    static SDL: OnceLock<Option<Sdl>> = OnceLock::new();
    SDL.get_or_init(|| match load() {
        Ok(sdl) => Some(sdl),
        Err(why) => {
            tracing::warn!("VICTORY_GAMEPADS=sdl: {why}; the pads come from XInput as before (tools\\get-sdl3.ps1 gets SDL3.dll)");
            None
        }
    })
    .as_ref()
}

#[cfg(windows)]
fn load() -> Result<Sdl, String> {
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
    };
    let path = match std::env::var_os("VICTORY_SDL_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => std::path::Path::new(&dir).join("SDL3.dll"),
        None => std::path::PathBuf::from("SDL3.dll"),
    };
    let wide: Vec<u16> = {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().chain([0]).collect()
    };
    let flags = if path.is_absolute() {
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
    } else {
        0
    };
    // SAFETY: a NUL-terminated path.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), flags) };
    if module.is_null() {
        return Err(format!("{} did not load ({})", path.display(), std::io::Error::last_os_error()));
    }
    let find = |name: &CStr| -> Result<*const c_void, String> {
        // SAFETY: a loaded module and a NUL-terminated name.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }
            .map(|f| f as *const c_void)
            .ok_or_else(|| format!("SDL3.dll has no {}", name.to_string_lossy()))
    };
    macro_rules! get {
        ($name:literal) => {
            // SAFETY: the export of that name has the SDL 3 header's signature.
            unsafe { std::mem::transmute::<*const c_void, _>(find($name)?) }
        };
    }
    let init: unsafe extern "C" fn(u32) -> bool = get!(c"SDL_Init");
    let get_error: unsafe extern "C" fn() -> *const c_char = get!(c"SDL_GetError");
    // SAFETY: the gamepad subsystem (it starts the joystick and event ones).
    if !unsafe { init(SDL_INIT_GAMEPAD) } {
        // SAFETY: SDL's own NUL-terminated message.
        let why = unsafe { CStr::from_ptr(get_error()) }.to_string_lossy().into_owned();
        return Err(format!("SDL_Init(SDL_INIT_GAMEPAD) failed: {why}"));
    }
    let sdl = Sdl {
        pump_events: get!(c"SDL_PumpEvents"),
        update_gamepads: get!(c"SDL_UpdateGamepads"),
        get_gamepads: get!(c"SDL_GetGamepads"),
        open_gamepad: get!(c"SDL_OpenGamepad"),
        close_gamepad: get!(c"SDL_CloseGamepad"),
        gamepad_connected: get!(c"SDL_GamepadConnected"),
        get_button: get!(c"SDL_GetGamepadButton"),
        get_axis: get!(c"SDL_GetGamepadAxis"),
        rumble: get!(c"SDL_RumbleGamepad"),
        get_name: get!(c"SDL_GetGamepadName"),
        free: get!(c"SDL_free"),
    };
    tracing::info!(path = %path.display(), "SDL3 loaded: gamepads come from SDL (VICTORY_GAMEPADS=sdl)");
    Ok(sdl)
}

#[cfg(not(windows))]
fn load() -> Result<Sdl, String> {
    Err("SDL3 is loaded on Windows only".into())
}

/// The four slots now: pads that went away are closed, new ones opened into
/// free slots in the order SDL lists them, then each is read.
pub(super) fn pads() -> [Option<PadState>; PADS] {
    let Some(sdl) = sdl() else {
        return [None; PADS];
    };
    // SAFETY: SDL's own update calls.
    unsafe {
        (sdl.pump_events)();
        (sdl.update_gamepads)();
    }
    let mut count: c_int = 0;
    // SAFETY: an out count; the array is SDL's, freed below.
    let list = unsafe { (sdl.get_gamepads)(&mut count) };
    let ids: Vec<u32> = if list.is_null() || count <= 0 {
        Vec::new()
    } else {
        // SAFETY: `count` ids at `list`.
        unsafe { std::slice::from_raw_parts(list, count as usize) }.to_vec()
    };
    if !list.is_null() {
        // SAFETY: SDL's allocation.
        unsafe { (sdl.free)(list.cast()) };
    }
    let mut open = lock();
    for slot in open.0.iter_mut() {
        if let Some((id, pad)) = *slot
            // SAFETY: a pad we opened.
            && (!ids.contains(&id) || !unsafe { (sdl.gamepad_connected)(pad as *mut Gamepad) })
        {
            // SAFETY: as above, closed once.
            unsafe { (sdl.close_gamepad)(pad as *mut Gamepad) };
            *slot = None;
            tracing::info!(id, "SDL gamepad gone");
        }
    }
    for &id in &ids {
        if open.0.iter().flatten().any(|&(open_id, _)| open_id == id) {
            continue;
        }
        let Some(free) = open.0.iter().position(Option::is_none) else {
            break;
        };
        // SAFETY: an id SDL listed.
        let pad = unsafe { (sdl.open_gamepad)(id) };
        if pad.is_null() {
            continue;
        }
        // SAFETY: an open pad; SDL's own NUL-terminated name, or null.
        let name = unsafe {
            let n = (sdl.get_name)(pad);
            if n.is_null() { String::new() } else { CStr::from_ptr(n).to_string_lossy().into_owned() }
        };
        tracing::info!(id, slot = free, name = %name, "SDL gamepad opened");
        open.0[free] = Some((id, pad as usize));
    }
    std::array::from_fn(|slot| open.0[slot].map(|(_, pad)| read(sdl, pad as *mut Gamepad)))
}

/// One pad's state. Sticks -1 to 1, up positive (SDL's Y grows downwards);
/// triggers 0 to 1; no dead zone, as the title applies its own.
fn read(sdl: &Sdl, pad: *mut Gamepad) -> PadState {
    // SAFETY: an open pad and SDL's own axis and button numbers.
    let axis = |a: c_int| f32::from(unsafe { (sdl.get_axis)(pad, a) });
    let stick = |a: c_int| (axis(a) / 32767.0).clamp(-1.0, 1.0);
    let trigger = |a: c_int| (axis(a) / 32767.0).clamp(0.0, 1.0);
    PadState {
        buttons: BUTTONS
            .iter()
            // SAFETY: as above.
            .filter(|&&(button, _)| unsafe { (sdl.get_button)(pad, button) })
            .fold(0, |all, &(_, bit)| all | bit),
        left_trigger: trigger(LEFT_TRIGGER),
        right_trigger: trigger(RIGHT_TRIGGER),
        left_x: stick(LEFT_X),
        left_y: -stick(LEFT_Y),
        right_x: stick(RIGHT_X),
        right_y: -stick(RIGHT_Y),
    }
}

/// The motors of the pad in `slot`, as the title asks, held until it asks
/// again (a duration of 0: no end, as XInput's motors; 0 speeds stop them).
pub(super) fn rumble(slot: usize, low: u16, high: u16) {
    let Some(sdl) = sdl() else { return };
    let open = lock();
    if let Some(Some((_, pad))) = open.0.get(slot) {
        // SAFETY: an open pad.
        unsafe { (sdl.rumble)(*pad as *mut Gamepad, low, high, 0) };
    }
}
