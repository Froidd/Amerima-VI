//! The title's clocks, optionally slowed (`VICTORY_TIME_SCALE=<x>`): the
//! performance counter, the tick counts and the system time advance `x`
//! times as fast as the host's from the title's first look at each.
//!
//! The title streams its models and textures a batch per frame, while its
//! cutscenes move by the clock: at 2 frames a second the opening's shots
//! went by with their people still at their lowest level of detail (the
//! title's own streaming queue held 1,000-4,500 requests while DirectStorage
//! sat idle, run ds2). With the clock slowed to about the title's frame
//! rate over 30, each shot lasts as many frames as on a console and is
//! shown whole; the picture is slow motion, which captures played back at
//! speed undo. Unset (the default), every call is the host's own.
//! `VICTORY_TIME_SCALE_AFTER=<seconds>` keeps the clocks as they are for
//! that long after the title's first look (its logos and menus are timed
//! by them too, and the scripted keys expect them at their usual pace);
//! each clock is slowed from its first reading after that.
//! shortcut: reads of the processor's time-stamp counter (`rdtsc`) in the
//! title's own code are not slowed; if the title times frames by it,
//! this changes nothing there.

use std::sync::OnceLock;

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Performance::QueryPerformanceCounter as host_counter;
use windows_sys::Win32::System::SystemInformation::{
    GetSystemTimeAsFileTime as host_time, GetSystemTimePreciseAsFileTime as host_precise_time,
    GetTickCount64 as host_ticks,
};
use windows_sys::core::BOOL;

use crate::{HleModule, hle_export};

/// The scale, if one is set and positive.
fn scale() -> Option<f64> {
    static SCALE: OnceLock<Option<f64>> = OnceLock::new();
    *SCALE.get_or_init(|| {
        let scale = std::env::var("VICTORY_TIME_SCALE").ok()?.trim().parse::<f64>().ok()?;
        (scale > 0.0 && scale != 1.0).then(|| {
            tracing::warn!(scale, "VICTORY_TIME_SCALE: the title's clocks are slowed");
            scale
        })
    })
}

/// `now` on a clock whose first reading was `base`, `scale` times as fast;
/// `now` itself until `VICTORY_TIME_SCALE_AFTER` has passed.
fn scaled(base: &OnceLock<i64>, now: i64, scale: f64) -> i64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    static AFTER: OnceLock<std::time::Duration> = OnceLock::new();
    let after = *AFTER.get_or_init(|| {
        let seconds = std::env::var("VICTORY_TIME_SCALE_AFTER").ok().and_then(|v| v.trim().parse::<f64>().ok());
        std::time::Duration::from_secs_f64(seconds.unwrap_or(0.0).max(0.0))
    });
    if START.get_or_init(std::time::Instant::now).elapsed() < after {
        return now;
    }
    let base = *base.get_or_init(|| now);
    base + ((now - base) as f64 * scale) as i64
}

pub extern "system" fn QueryPerformanceCounter(out: *mut i64) -> BOOL {
    static BASE: OnceLock<i64> = OnceLock::new();
    let mut now = 0;
    // SAFETY: a valid out pointer of ours.
    let ok = unsafe { host_counter(&mut now) };
    if !out.is_null() {
        let value = scale().map_or(now, |s| scaled(&BASE, now, s));
        // SAFETY: checked non-null; the title passes room for the count.
        unsafe { out.write(value) };
    }
    ok
}

pub extern "system" fn GetTickCount64() -> u64 {
    static BASE: OnceLock<i64> = OnceLock::new();
    // SAFETY: a plain query.
    let now = unsafe { host_ticks() } as i64;
    scale().map_or(now, |s| scaled(&BASE, now, s)) as u64
}

pub extern "system" fn GetTickCount() -> u32 {
    GetTickCount64() as u32
}

fn file_time(out: *mut FILETIME, base: &OnceLock<i64>, read: unsafe extern "system" fn(*mut FILETIME)) {
    let mut now = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    // SAFETY: a valid out pointer of ours.
    unsafe { read(&mut now) };
    let now = (u64::from(now.dwHighDateTime) << 32 | u64::from(now.dwLowDateTime)) as i64;
    let value = scale().map_or(now, |s| scaled(base, now, s)) as u64;
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for the time.
        unsafe {
            out.write(FILETIME { dwLowDateTime: value as u32, dwHighDateTime: (value >> 32) as u32 })
        };
    }
}

pub extern "system" fn GetSystemTimeAsFileTime(out: *mut FILETIME) {
    static BASE: OnceLock<i64> = OnceLock::new();
    file_time(out, &BASE, host_time);
}

pub extern "system" fn GetSystemTimePreciseAsFileTime(out: *mut FILETIME) {
    static BASE: OnceLock<i64> = OnceLock::new();
    file_time(out, &BASE, host_precise_time);
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "clock",
        dlls: &[
            "kernel32.dll",
            "kernelbase.dll",
            "api-ms-win-core-profile-*",
            "api-ms-win-core-sysinfo-*",
        ],
        exports: vec![
            hle_export!(QueryPerformanceCounter),
            hle_export!(GetTickCount64),
            hle_export!(GetTickCount),
            hle_export!(GetSystemTimeAsFileTime),
            hle_export!(GetSystemTimePreciseAsFileTime),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scaled_clock_starts_at_its_first_reading_and_runs_slower() {
        let base = OnceLock::new();
        assert_eq!(scaled(&base, 1_000, 0.1), 1_000);
        assert_eq!(scaled(&base, 2_000, 0.1), 1_100);
        assert_eq!(scaled(&base, 11_000, 0.1), 2_000);
    }
}
