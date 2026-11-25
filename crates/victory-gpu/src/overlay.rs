//! A debug overlay over the title's window: what the frame is spending its
//! time on, while one plays.
//!
//! Until 2026-11-25 the only live display was the window's caption (fps,
//! ms a frame, draws a frame, set once a second by a thread of ours); the
//! rest of what a run does was in the log's `fps,` lines, read after the
//! run. The overlay shows those numbers over the picture:
//!
//! 1. frames a second and ms a frame, the lowest and highest frame rate of
//!    the last minute, and a bar a sample (one each second or each frame,
//!    whichever is longer) of ms a frame over that minute;
//! 2. the frame's parts: preparing submissions (of it copies of title
//!    memory and textures, ms and MB), waiting for the card, copying back
//!    what shaders wrote (ms and MB);
//! 3. draws a frame, draws dropped without a host pipeline, pipelines
//!    queued and not made yet;
//! 4. textures picked by index: uploaded so far, waiting (the backlog of
//!    due slots), passed over unmapped;
//! 5. the card's memory the system gives the process (use / budget, and the
//!    PC's memory shared with the card) and the process's own memory;
//! 6. whether the relay lands submissions (`VICTORY_RELAY`) and the host
//!    lists in the air;
//! 7. warnings when they happen, in red: host pipelines refused (count),
//!    DirectStorage requests failed (count), the host device removed (its
//!    reason).
//!
//! At level 2 (`VICTORY_OVERLAY=2`, or Shift+F10) it adds the queue of
//! textures picked by index, and in diagnostics builds the slow write-watch
//! askings, the reasons most draws were dropped for, and with
//! `VICTORY_GPU_TIMING` the three slowest pipelines on the card.
//!
//! Every number is one the frame line computes anyway, or a counter
//! already kept: [`frame`] is called by the frame meter once a second (or
//! once a frame, whichever is longer) and only stores the numbers under a
//! lock nobody holds for long; nothing new is measured on the presenting
//! thread. The memory figures are asked by the overlay's thread.
//!
//! **Why a window of its own.** Drawing into the title's picture would
//! touch the presenting path (a pass over the back buffer, a font texture,
//! a pipeline of ours), cost card time in a frame already bound by the
//! card, and show in the frame captures. A layered window of ours
//! (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE |
//! WS_EX_TOOLWINDOW`, per-pixel alpha through `UpdateLayeredWindow`) is
//! composed by the system over the title's window instead: the title's
//! swap chain, its input and its frame time do not change, the mouse goes
//! through it, it never takes the focus and is not on the task bar. It is
//! owned by a thread of ours with its own message loop, which redraws it
//! about four times a second with GDI text (Consolas, a system font;
//! nothing is shipped) on a dark half-transparent box, and follows the
//! title's window twenty times a second. The title's window belongs to a
//! title thread that may not pump messages for seconds: the overlay only
//! reads it with calls that send it nothing (its rectangle, whether it is
//! minimised, the window above it) and never makes it the owner of ours.
//!
//! **Where it stands.** Over the top-left corner of the title's client
//! area. While a window of this process is in front it is topmost; while
//! another program's window is, it stays directly above the title's window
//! in the z-order instead (so it is seen where the title is seen and
//! covered where the title is covered, without hiding). It is hidden while
//! the title's window is minimised or hidden.
//!
//! **Switches.** Off by default. `VICTORY_OVERLAY=1` shows it from the
//! first frame, `=2` with more lines, `=0` turns it off for good (F10 too).
//! F10 shows or hides it while a window of the process is in front (the
//! overlay's thread polls `GetAsyncKeyState`, as the title's keyboard does;
//! the title is not told anything else, and F10's menu mode is already
//! kept from the title's window by `victory-hle`'s window procedure);
//! Shift+F10 switches between the two levels. Works in release builds
//! without the `diagnostics` feature for the basic lines.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

/// The numbers of one frame line, handed over by the frame meter.
#[derive(Clone, Debug, Default)]
pub(crate) struct Frame {
    pub(crate) fps: f64,
    pub(crate) ms: f64,
    /// Ms a frame preparing submissions.
    pub(crate) preparing: f64,
    /// Of it, copies of title memory: ms and MB a frame.
    pub(crate) copies: [f64; 2],
    /// Of it, textures: ms and MB a frame.
    pub(crate) textures: [f64; 2],
    /// Ms a frame waiting for the card.
    pub(crate) card: f64,
    /// Copying back what shaders wrote: ms and MB a frame.
    pub(crate) back: [f64; 2],
    pub(crate) draws: f64,
    /// Draws a frame dropped without a host pipeline.
    pub(crate) dropped: f64,
    /// Host pipelines queued and not made yet.
    pub(crate) making: u64,
    /// Host lists in the air, if the line was free to look.
    pub(crate) in_air: Option<usize>,
    /// The reasons most draws were dropped for, with how many a frame.
    #[cfg(feature = "diagnostics")]
    pub(crate) drops: Vec<(String, f64)>,
    /// Write-watch askings of a millisecond or more: a frame, ms a frame,
    /// the longest in ms.
    #[cfg(feature = "diagnostics")]
    pub(crate) slow: [f64; 3],
}

/// The newest frame line, when it came, and how many came before.
struct Latest {
    frame: Frame,
    at: Instant,
    seq: u64,
}

static LATEST: Mutex<Option<Latest>> = Mutex::new(None);
/// The title's window (an `HWND`'s bits), 0 before the first frame.
static TITLE: AtomicUsize = AtomicUsize::new(0);
/// Lines shown: 0 hidden, 1, 2 (`VICTORY_OVERLAY`, F10).
static LEVEL: AtomicU8 = AtomicU8::new(0);
/// The overlay's own window (an `HWND`'s bits), 0 while there is none.
static WINDOW: AtomicUsize = AtomicUsize::new(0);
/// Host pipelines the host refused to make.
static REFUSED: AtomicU64 = AtomicU64::new(0);
/// DirectStorage requests that failed.
static STORAGE_FAILED: AtomicU64 = AtomicU64::new(0);
/// The slowest pipelines on the card in the last timing table
/// (`VICTORY_GPU_TIMING`): ms a frame and what ran.
#[cfg(feature = "diagnostics")]
static SLOWEST: Mutex<Vec<(f64, String)>> = Mutex::new(Vec::new());

/// `VICTORY_OVERLAY`: `None` with `0` (no overlay, no key), else the level
/// shown from the first frame (0 when unset: hidden until F10).
fn asked() -> Option<u8> {
    static ASKED: OnceLock<Option<u8>> = OnceLock::new();
    *ASKED.get_or_init(|| match std::env::var("VICTORY_OVERLAY").ok().as_deref().map(str::trim) {
        None | Some("") => Some(0),
        Some("0") => None,
        Some("2") => Some(2),
        Some(_) => Some(1),
    })
}

/// The frame meter's numbers for the overlay (presenting thread, about
/// once a second): stored, and the overlay's thread started the first
/// time. Never waits for the overlay.
pub(crate) fn frame(title: HWND, frame: Frame) {
    let Some(level) = asked() else { return };
    TITLE.store(title.0 as usize, Ordering::Relaxed);
    {
        let mut latest = LATEST.lock().unwrap_or_else(|e| e.into_inner());
        let seq = latest.as_ref().map_or(0, |l| l.seq + 1);
        *latest = Some(Latest { frame, at: Instant::now(), seq });
    }
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        LEVEL.store(level, Ordering::Relaxed);
        if let Err(e) = std::thread::Builder::new().name("victory-overlay".into()).spawn(run) {
            tracing::warn!("no thread for the overlay (VICTORY_OVERLAY): {e}");
        }
    });
}

/// The host refused to make a pipeline (for the warning line).
pub(crate) fn refused() {
    REFUSED.fetch_add(1, Ordering::Relaxed);
}

/// A DirectStorage request failed (for the warning line).
pub fn storage_failed() {
    STORAGE_FAILED.fetch_add(1, Ordering::Relaxed);
}

/// The slowest pipelines of a timing table (`VICTORY_GPU_TIMING`): ms a
/// frame and what ran.
#[cfg(feature = "diagnostics")]
pub(crate) fn slowest(rows: Vec<(f64, String)>) {
    *SLOWEST.lock().unwrap_or_else(|e| e.into_inner()) = rows;
}

/// Everything a drawing shows, gathered by the overlay's thread.
#[derive(Default)]
struct Snapshot {
    level: u8,
    frame: Option<Frame>,
    /// Seconds since the last frame line.
    quiet: f64,
    /// (fps, ms) of the frame lines of the last minute, oldest first.
    history: Vec<(f64, f64)>,
    /// Textures picked by index: uploaded so far, their MB, waiting,
    /// passed over unmapped.
    picked: [u64; 4],
    /// Their queue: slots, due, waiting for their memory, uploaded in part,
    /// the oldest's age in frames.
    queue: [u64; 5],
    /// The card's memory: budget and use of its own, then of the PC's
    /// memory shared with it (bytes).
    card: Option<[u64; 4]>,
    /// The process: in physical memory, committed (bytes).
    process: (u64, u64),
    relay: bool,
    refused: u64,
    storage_failed: u64,
    /// The host device's removal reason (an HRESULT).
    removed: Option<i32>,
    slowest: Vec<(f64, String)>,
}

impl Snapshot {
    fn read(level: u8, history: &mut History) -> Snapshot {
        let latest = LATEST.lock().unwrap_or_else(|e| e.into_inner());
        let (frame, quiet) = match latest.as_ref() {
            Some(l) => {
                history.add(l);
                (Some(l.frame.clone()), l.at.elapsed().as_secs_f64())
            }
            None => (None, 0.0),
        };
        drop(latest);
        let host = crate::host::host();
        let load = |a: &AtomicU64| a.load(Ordering::Relaxed);
        Snapshot {
            level,
            frame,
            quiet,
            history: history.samples.iter().map(|s| (s.1, s.2)).collect(),
            picked: [
                load(&crate::draw::HEAP_TEXTURES),
                load(&crate::draw::HEAP_TEXTURE_BYTES) >> 20,
                load(&crate::draw::HEAP_TEXTURES_WAITING),
                load(&crate::draw::HEAP_TEXTURES_AWAY),
            ],
            queue: crate::draw::HEAP_TEXTURES_QUEUE.each_ref().map(load),
            card: host.and_then(|h| h.video_memory()),
            process: process_memory(),
            relay: crate::host::relay(),
            refused: load(&REFUSED),
            storage_failed: load(&STORAGE_FAILED),
            // SAFETY: a plain query of a live device (free-threaded).
            removed: host.and_then(|h| unsafe { h.device.GetDeviceRemovedReason() }.err().map(|e| e.code().0)),
            #[cfg(feature = "diagnostics")]
            slowest: SLOWEST.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            #[cfg(not(feature = "diagnostics"))]
            slowest: Vec::new(),
        }
    }
}

/// The frame lines of the last minute: when, fps, ms.
#[derive(Default)]
struct History {
    samples: VecDeque<(Instant, f64, f64)>,
    seq: Option<u64>,
}

impl History {
    const SPAN: Duration = Duration::from_secs(60);

    fn add(&mut self, latest: &Latest) {
        if self.seq != Some(latest.seq) {
            self.seq = Some(latest.seq);
            self.samples.push_back((latest.at, latest.frame.fps, latest.frame.ms));
        }
        while self.samples.front().is_some_and(|s| s.0.elapsed() > Self::SPAN) {
            self.samples.pop_front();
        }
    }
}

/// The process's memory in bytes: in physical memory, and committed.
fn process_memory() -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (c.WorkingSetSize as u64, c.PagefileUsage as u64)
}

const WHITE: COLORREF = COLORREF(0x00F0_F0F0);
const GREY: COLORREF = COLORREF(0x00A0_A0A0);
const YELLOW: COLORREF = COLORREF(0x0060_E0FF);
const RED: COLORREF = COLORREF(0x0050_50FF);

/// The text lines and their colours.
fn lines(s: &Snapshot) -> Vec<(String, COLORREF)> {
    let mut out = Vec::new();
    let gb = |b: u64| b as f64 / f64::from(1u32 << 30);
    match &s.frame {
        None => out.push(("no frame presented yet".to_owned(), YELLOW)),
        Some(f) => {
            let mut first = format!("{:.1} fps  {:.0} ms/frame", f.fps, f.ms);
            if s.history.len() > 1 {
                let fps = s.history.iter().map(|h| h.0);
                let (low, high) = fps.fold((f64::MAX, 0.0f64), |(l, h), v| (l.min(v), h.max(v)));
                let worst = s.history.iter().map(|h| h.1).fold(0.0f64, f64::max);
                first.push_str(&format!("   last minute: {low:.1}-{high:.1} fps, slowest {worst:.0} ms"));
            }
            out.push((first, WHITE));
            // (A line comes once a second or once a frame: frames of 4 s
            // are not a pause.)
            if s.quiet >= (3.0f64).max(f.ms * 3.0 / 1e3) {
                out.push((
                    format!("no frame for {:.0} s (loading, translating shaders, or a long frame)", s.quiet),
                    YELLOW,
                ));
            }
            out.push((
                format!(
                    "preparing {:.0} ms (copies {:.0} ms {:.1} MB, textures {:.0} ms {:.1} MB), card {:.0} ms, copying back {:.0} ms {:.1} MB",
                    f.preparing, f.copies[0], f.copies[1], f.textures[0], f.textures[1], f.card, f.back[0], f.back[1]
                ),
                WHITE,
            ));
            out.push((
                format!(
                    "{:.0} draws/frame, {:.0} dropped without a host pipeline, {} pipelines being made",
                    f.draws, f.dropped, f.making
                ),
                if f.dropped >= 1.0 || f.making > 0 { YELLOW } else { WHITE },
            ));
        }
    }
    let [uploaded, mb, waiting, away] = s.picked;
    out.push((
        format!("textures by index: {uploaded} uploaded ({mb} MB), {waiting} waiting, {away} passed over unmapped"),
        if waiting > 0 { YELLOW } else { WHITE },
    ));
    let process = format!("process {:.1} GB in RAM, {:.1} GB committed", gb(s.process.0), gb(s.process.1));
    out.push(match s.card {
        Some([budget, used, shared_budget, shared]) => (
            format!(
                "card memory {:.1} / {:.1} GB, shared {:.1} / {:.1} GB; {process}",
                gb(used),
                gb(budget),
                gb(shared),
                gb(shared_budget)
            ),
            if used > budget { RED } else { WHITE },
        ),
        None => (format!("card memory unknown; {process}"), WHITE),
    });
    let air = s.frame.as_ref().and_then(|f| f.in_air).map_or(String::new(), |n| format!(", {n} lists in the air"));
    out.push((format!("relay {}{air}", if s.relay { "on" } else { "off" }), WHITE));
    if s.level >= 2 {
        let [queued, due, away, partly, oldest] = s.queue;
        out.push((
            format!(
                "texture queue: {queued} slots, {due} due (oldest {oldest} frames), {away} waiting for memory, {partly} in part"
            ),
            GREY,
        ));
        #[cfg(feature = "diagnostics")]
        if let Some(f) = &s.frame {
            out.push((
                format!(
                    "write-watch askings of 1 ms or more: {:.1}/frame, {:.1} ms/frame, the longest {:.1} ms",
                    f.slow[0], f.slow[1], f.slow[2]
                ),
                GREY,
            ));
            for (why, n) in &f.drops {
                out.push((format!("dropped {n:.1}/frame: {}", clip(why, 100)), GREY));
            }
        }
        for (ms, what) in s.slowest.iter().take(3) {
            out.push((format!("card {ms:.2} ms/frame: {}", clip(what, 100)), GREY));
        }
    }
    let mut warnings = Vec::new();
    if s.refused > 0 {
        warnings.push(format!("{} host pipelines refused", s.refused));
    }
    if s.storage_failed > 0 {
        warnings.push(format!("{} DirectStorage requests failed", s.storage_failed));
    }
    if let Some(hr) = s.removed {
        warnings.push(format!("DEVICE REMOVED ({:#010x})", hr as u32));
    }
    if !warnings.is_empty() {
        out.push((format!("! {}", warnings.join(", ")), RED));
    }
    out.push(("F10 hide, Shift+F10 more/fewer lines".to_owned(), GREY));
    out
}

/// `text` cut to `most` characters.
fn clip(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_owned(),
    }
}

/// The overlay's thread: polls the key, redraws, follows the title's window.
fn run() {
    let mut view = View::default();
    let mut history = History::default();
    let mut drawn: Option<Instant> = None;
    let mut keys = [false; 2];
    loop {
        // SAFETY: waits for this thread's messages or 50 ms, then
        // dispatches them (the overlay's window is this thread's).
        unsafe {
            MsgWaitForMultipleObjects(None, false, 50, QS_ALLINPUT);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        let title = HWND(TITLE.load(Ordering::Relaxed) as *mut _);
        let mut changed = false;
        if ours_in_front() {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F10, VK_SHIFT};
            // SAFETY: plain queries.
            let down = unsafe { GetAsyncKeyState(i32::from(VK_F10)) } < 0;
            // SAFETY: as above.
            let shift = unsafe { GetAsyncKeyState(i32::from(VK_SHIFT)) } < 0;
            if down && !keys[0] {
                let level = LEVEL.load(Ordering::Relaxed);
                let next = match (shift, level) {
                    (true, 2) => 1,
                    (true, _) => 2,
                    (false, 0) => asked().unwrap_or(1).max(1),
                    (false, _) => 0,
                };
                LEVEL.store(next, Ordering::Relaxed);
                changed = true;
            }
            keys = [down, shift];
        } else {
            keys = [false; 2];
        }
        let level = LEVEL.load(Ordering::Relaxed);
        if level > 0 && (changed || drawn.is_none_or(|d| d.elapsed() >= Duration::from_millis(250))) {
            drawn = Some(Instant::now());
            let snapshot = Snapshot::read(level, &mut history);
            view.draw(&lines(&snapshot), &snapshot.history);
        }
        view.follow(title, level);
    }
}

/// Whether the window in front is one of this process's.
fn ours_in_front() -> bool {
    // SAFETY: plain queries.
    unsafe {
        let front = GetForegroundWindow();
        if front.is_invalid() {
            return false;
        }
        let mut process = 0;
        GetWindowThreadProcessId(front, Some(&mut process));
        process == std::process::id()
    }
}

/// Whether a window is topmost.
fn topmost(window: HWND) -> bool {
    // SAFETY: a plain query (any window; 0 if it is gone).
    let style = unsafe { GetWindowLongW(window, GWL_EXSTYLE) } as u32;
    style & WS_EX_TOPMOST.0 != 0
}

/// Pixels between the title's corner and the overlay, and inside the box.
const MARGIN: i32 = 8;
const PAD: i32 = 6;
/// The bars of ms a frame: height, and width of one.
const BARS_HEIGHT: i32 = 22;
const BAR: i32 = 4;
/// The box's colour (a DIB pixel, alpha 0) and its alpha.
const BOX: u32 = 0x0014_1418;
const BOX_ALPHA: u32 = 0xB4;

/// The overlay's window and what is drawn in it.
#[derive(Default)]
struct View {
    window: Option<HWND>,
    dc: Option<HDC>,
    font: Option<HFONT>,
    /// The DIB drawn into: bitmap, pixels, width, height.
    bitmap: Option<(HBITMAP, *mut u32, i32, i32)>,
    shown: bool,
    topmost: bool,
    at: (i32, i32),
}

impl View {
    /// Draws `lines` and the bars of `history` (fps, ms) into the window,
    /// made the first time.
    fn draw(&mut self, lines: &[(String, COLORREF)], history: &[(f64, f64)]) {
        let Some(window) = self.window.or_else(make_window) else { return };
        self.window = Some(window);
        WINDOW.store(window.0 as usize, Ordering::Relaxed);
        // SAFETY: GDI calls on a memory DC, font and DIB of ours; the
        // pixel writes stay inside the DIB's width * height.
        unsafe {
            let dc = *self.dc.get_or_insert_with(|| CreateCompatibleDC(None));
            let font = *self.font.get_or_insert_with(|| {
                CreateFontW(
                    -15,
                    0,
                    0,
                    0,
                    FW_NORMAL.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    ANTIALIASED_QUALITY,
                    u32::from(FIXED_PITCH.0 | FF_MODERN.0),
                    w!("Consolas"),
                )
            });
            SelectObject(dc, font.into());
            let mut metrics = TEXTMETRICW::default();
            let _ = GetTextMetricsW(dc, &mut metrics);
            let line = metrics.tmHeight.max(1);
            let texts: Vec<Vec<u16>> = lines.iter().map(|(t, _)| t.encode_utf16().collect()).collect();
            let widest = texts
                .iter()
                .map(|t| {
                    let mut size = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, t, &mut size);
                    size.cx
                })
                .max()
                .unwrap_or(0);
            let width = (widest + 2 * PAD).max(120);
            let height = 2 * PAD + line * texts.len() as i32 + BARS_HEIGHT + PAD;
            if self.bitmap.is_none_or(|b| b.2 != width || b.3 != height) {
                if let Some((old, ..)) = self.bitmap.take() {
                    let _ = DeleteObject(old.into());
                }
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width,
                        biHeight: -height,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits = std::ptr::null_mut();
                let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                    return;
                };
                SelectObject(dc, bitmap.into());
                self.bitmap = Some((bitmap, bits.cast(), width, height));
            }
            let Some((_, bits, ..)) = self.bitmap else { return };
            let pixels = std::slice::from_raw_parts_mut(bits, (width * height) as usize);
            pixels.fill(BOX);
            SetBkMode(dc, TRANSPARENT);
            let mut y = PAD;
            for (i, (text, (_, colour))) in texts.iter().zip(lines).enumerate() {
                SetTextColor(dc, *colour);
                let _ = TextOutW(dc, PAD, y, text);
                y += line;
                if i == 0 {
                    // The bars of ms a frame, under the first line.
                    bars(pixels, width, PAD, y + 2, BARS_HEIGHT - 4, history);
                    y += BARS_HEIGHT;
                }
            }
            let _ = GdiFlush();
            // Per-pixel alpha, premultiplied: the box half-transparent,
            // whatever was drawn on it (GDI leaves alpha 0) opaque.
            for p in pixels.iter_mut() {
                *p = if *p == BOX {
                    let c = |shift: u32| ((BOX >> shift & 0xFF) * BOX_ALPHA / 0xFF) << shift;
                    BOX_ALPHA << 24 | c(16) | c(8) | c(0)
                } else {
                    *p | 0xFF00_0000
                };
            }
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let at = POINT { x: self.at.0, y: self.at.1 };
            let size = SIZE { cx: width, cy: height };
            let _ = UpdateLayeredWindow(
                window,
                None,
                Some(&at),
                Some(&size),
                Some(dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    /// Puts the window over the top-left corner of `title`'s client area,
    /// above it in the z-order, or hides it.
    fn follow(&mut self, title: HWND, level: u8) {
        let Some(window) = self.window else { return };
        // SAFETY: queries of the title's window that send it nothing, and
        // calls on our own window.
        unsafe {
            let mut client = RECT::default();
            let mut corner = POINT::default();
            let visible = level > 0
                && !title.is_invalid()
                && IsWindow(Some(title)).as_bool()
                && IsWindowVisible(title).as_bool()
                && !IsIconic(title).as_bool()
                && GetClientRect(title, &mut client).is_ok()
                && client.right > 0
                && client.bottom > 0
                && ClientToScreen(title, &mut corner).as_bool();
            if !visible {
                if self.shown {
                    let _ = ShowWindow(window, SW_HIDE);
                    self.shown = false;
                }
                return;
            }
            let at = (corner.x + MARGIN, corner.y + MARGIN);
            let front = ours_in_front();
            let title_top = topmost(title);
            let (after, top) = if front {
                (if self.topmost && self.shown { None } else { Some(HWND_TOPMOST) }, true)
            } else {
                if self.topmost && !title_top {
                    let _ = SetWindowPos(window, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    self.topmost = false;
                }
                // Right above the title's window: below the window above it.
                let after = match GetWindow(title, GW_HWNDPREV) {
                    Ok(above) if above == window => None,
                    Ok(above) if topmost(above) == title_top => Some(above),
                    _ => Some(if title_top { HWND_TOPMOST } else { HWND_TOP }),
                };
                (after, title_top)
            };
            if after.is_none() && self.shown && self.at == at {
                return;
            }
            let mut flags = SWP_NOACTIVATE | SWP_NOSIZE | SWP_SHOWWINDOW;
            if after.is_none() {
                flags |= SWP_NOZORDER;
            }
            let _ = SetWindowPos(window, after, at.0, at.1, 0, 0, flags);
            (self.topmost, self.shown, self.at) = (top, true, at);
        }
    }
}

/// Draws a bar for each sample of `history` (fps, ms), newest at the right,
/// heights against the slowest: green under 34 ms, yellow under 100, red
/// above.
fn bars(pixels: &mut [u32], width: i32, x: i32, y: i32, height: i32, history: &[(f64, f64)]) {
    let most = ((width - 2 * x) / BAR).max(0) as usize;
    let shown = &history[history.len().saturating_sub(most)..];
    let slowest = shown.iter().map(|h| h.1).fold(1.0f64, f64::max);
    for (i, &(_, ms)) in shown.iter().enumerate() {
        let colour = match ms {
            ..34.0 => 0x0050_D060,
            ..100.0 => 0x00F0_D040,
            _ => 0x00F0_5040,
        };
        let tall = ((ms / slowest * f64::from(height)).ceil() as i32).clamp(1, height);
        let left = x + i as i32 * BAR;
        for row in y + height - tall..y + height {
            for col in left..left + BAR - 1 {
                if let Some(p) = pixels.get_mut((row * width + col) as usize) {
                    *p = colour;
                }
            }
        }
    }
    // The base line.
    for col in x..width - x {
        if let Some(p) = pixels.get_mut(((y + height) * width + col) as usize) {
            *p = 0x0060_6060;
        }
    }
}

extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        // The mouse goes through (WS_EX_TRANSPARENT says so too) and a
        // click never activates it.
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // SAFETY: the default handling for our window.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

/// The overlay's window: layered, click-through, topmost, never active, not
/// on the task bar; hidden until placed.
fn make_window() -> Option<HWND> {
    const CLASS: PCWSTR = w!("VIctoryOverlay");
    // SAFETY: registers our class once and creates a window of it.
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let made = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            CLASS,
            w!("VIctory overlay"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        );
        match made {
            Ok(window) => Some(window),
            Err(e) => {
                tracing::warn!("no overlay window (VICTORY_OVERLAY): {e}");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // (The default fills the diagnostics builds' fields.)
    #[cfg_attr(not(feature = "diagnostics"), allow(clippy::needless_update))]
    fn made_up(n: f64) -> Frame {
        Frame {
            fps: 3.2 + n / 10.0,
            ms: 310.0 - n,
            preparing: 120.0,
            copies: [40.0, 12.5],
            textures: [60.0, 30.0],
            card: 150.0,
            back: [25.0, 4.0],
            draws: 3456.0,
            dropped: 12.0,
            making: 3,
            in_air: Some(7),
            ..Default::default()
        }
    }

    /// The lines say the frame's numbers, the warnings only when there are
    /// any, and level 2 adds the texture queue.
    #[test]
    fn the_lines_say_the_numbers() {
        let mut s = Snapshot {
            level: 1,
            frame: Some(made_up(0.0)),
            history: vec![(2.0, 500.0), (3.2, 310.0)],
            picked: [100, 50, 20, 3],
            card: Some([16 << 30, 8 << 30, 32 << 30, 1 << 30]),
            relay: true,
            ..Default::default()
        };
        let text: Vec<String> = lines(&s).into_iter().map(|l| l.0).collect();
        assert!(text[0].starts_with("3.2 fps  310 ms/frame   last minute: 2.0-3.2 fps, slowest 500 ms"), "{text:?}");
        assert!(text[1].contains("copies 40 ms 12.5 MB") && text[1].contains("card 150 ms"), "{text:?}");
        assert!(text[2].starts_with("3456 draws/frame, 12 dropped"), "{text:?}");
        assert!(text[3].contains("20 waiting"), "{text:?}");
        assert!(text[4].starts_with("card memory 8.0 / 16.0 GB"), "{text:?}");
        assert_eq!(text[5], "relay on, 7 lists in the air");
        assert!(!text.iter().any(|t| t.starts_with('!')), "{text:?}");
        s.refused = 2;
        s.removed = Some(0x887A_0006_u32 as i32);
        s.level = 2;
        let text: Vec<String> = lines(&s).into_iter().map(|l| l.0).collect();
        assert!(text.iter().any(|t| t.starts_with("texture queue:")), "{text:?}");
        assert!(text.iter().any(|t| t == "! 2 host pipelines refused, DEVICE REMOVED (0x887a0006)"), "{text:?}");
    }

    /// Pumps this thread's messages for `ms`.
    fn pump_for(ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            // SAFETY: the standard message loop of this thread's window.
            unsafe {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn rect(window: HWND) -> RECT {
        let mut r = RECT::default();
        // SAFETY: a plain query.
        unsafe { GetWindowRect(window, &mut r) }.unwrap();
        r
    }

    /// Over a plain window of ours, with made-up numbers: the overlay's
    /// window is made, layered and click-through, sits at the window's
    /// client corner and follows it when it moves. With
    /// `VICTORY_OVERLAY_SHOT=<file.bmp>` the screen under the window is
    /// saved there at the end. Needs a desktop: run by hand
    /// (`cargo test -p victory-gpu overlay -- --ignored`).
    #[test]
    #[ignore = "makes windows on the desktop"]
    fn the_overlay_follows_a_window() {
        // SAFETY: a window of this thread, moved and destroyed by it.
        let parent = unsafe {
            let instance = GetModuleHandleW(None).unwrap();
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(test_proc),
                hInstance: instance.into(),
                lpszClassName: w!("VIctoryOverlayTest"),
                hbrBackground: HBRUSH(GetStockObject(DKGRAY_BRUSH).0),
                ..Default::default()
            };
            RegisterClassExW(&class);
            CreateWindowExW(
                WS_EX_TOPMOST,
                w!("VIctoryOverlayTest"),
                w!("overlay test"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                100,
                100,
                1280,
                400,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .unwrap()
        };
        frame(parent, made_up(0.0));
        LEVEL.store(2, Ordering::Relaxed);
        refused();
        for n in 1..12 {
            pump_for(250);
            frame(parent, made_up(f64::from(n)));
        }
        let overlay = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
        assert!(!overlay.is_invalid(), "no overlay window");
        // SAFETY: plain queries.
        let (style, visible) =
            unsafe { (GetWindowLongW(overlay, GWL_EXSTYLE) as u32, IsWindowVisible(overlay).as_bool()) };
        for (flag, name) in [(WS_EX_LAYERED, "layered"), (WS_EX_TRANSPARENT, "click-through"), (WS_EX_NOACTIVATE, "never active")] {
            assert!(style & flag.0 != 0, "not {name}: {style:#x}");
        }
        assert!(visible, "overlay not shown");
        let corner = |w: HWND| {
            let mut p = POINT::default();
            // SAFETY: a plain query.
            let _ = unsafe { ClientToScreen(w, &mut p) };
            p
        };
        let (before, client) = (rect(overlay), corner(parent));
        assert_eq!((before.left, before.top), (client.x + MARGIN, client.y + MARGIN));
        assert!(before.right - before.left > 300 && before.bottom - before.top > 100, "{before:?}");
        // SAFETY: our own window.
        unsafe { SetWindowPos(parent, None, 300, 250, 0, 0, SWP_NOSIZE | SWP_NOZORDER) }.unwrap();
        pump_for(400);
        let after = rect(overlay);
        assert_eq!((after.left - before.left, after.top - before.top), (200, 150), "did not follow: {before:?} {after:?}");
        pump_for(600);
        if let Some(path) = std::env::var_os("VICTORY_OVERLAY_SHOT") {
            let r = rect(parent);
            save_screen(&r, std::path::Path::new(&path));
        }
        // SAFETY: plain queries.
        unsafe {
            let _ = ShowWindow(parent, SW_MINIMIZE);
            pump_for(400);
            assert!(!IsWindowVisible(overlay).as_bool(), "shown over a minimised window");
            let _ = DestroyWindow(parent);
        }
    }

    extern "system" fn test_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // SAFETY: the default handling for our window.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    /// Saves the screen in `r` as a 32-bit BMP.
    fn save_screen(r: &RECT, path: &std::path::Path) {
        let (width, height) = (r.right - r.left, r.bottom - r.top);
        // SAFETY: GDI on the screen's DC and a DIB of ours.
        let pixels = unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, bitmap.into());
            BitBlt(dc, 0, 0, width, height, Some(screen), r.left, r.top, SRCCOPY | CAPTUREBLT).unwrap();
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), (width * height * 4) as usize).to_vec();
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            pixels
        };
        let mut file = Vec::new();
        file.extend_from_slice(b"BM");
        file.extend_from_slice(&(54 + pixels.len() as u32).to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(&54u32.to_le_bytes());
        file.extend_from_slice(&40u32.to_le_bytes());
        file.extend_from_slice(&width.to_le_bytes());
        file.extend_from_slice(&(-height).to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&32u16.to_le_bytes());
        file.extend_from_slice(&[0; 24]);
        file.extend_from_slice(&pixels);
        std::fs::write(path, file).unwrap();
    }
}
