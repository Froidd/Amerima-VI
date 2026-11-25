//! What chosen programs read and write in title memory, as the title sees
//! it (diagnostics builds, `VICTORY_PEEK=<hash>[,<hash>...]`).
//!
//! For each dispatch of a listed program, on every `VICTORY_PEEK_EVERY`-th
//! frame (default 8), a log line gives the first bytes of each buffer it
//! reads or writes through its tables, read from title memory when the
//! dispatch is recorded: the title's inputs as the program gets them. The
//! ranges it writes are kept, and the dispatches of the next frames log
//! them again with their age in frames: whether what the shaders wrote has
//! reached title memory, and how many frames after the dispatch. That is
//! what a title that reads a GPU result back N frames later finds there.
//!
//! Made for the title's water-height queries (a program that reads a few
//! query records and writes one height per record into a small buffer the
//! CPU reads): whether the heights arrive, arrive late, or are the "no
//! water" value the program writes for records the CPU marked so.

use std::sync::Mutex;

/// The listed program hashes; empty when the switch is not set.
fn listed() -> &'static [String] {
    static LIST: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    LIST.get_or_init(|| {
        std::env::var("VICTORY_PEEK")
            .map(|v| v.split(',').map(|h| h.trim().to_ascii_lowercase()).filter(|h| h.len() == 16).collect())
            .unwrap_or_default()
    })
}

/// Every how many frames the dispatches are logged.
fn every() -> u64 {
    static EVERY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *EVERY.get_or_init(|| {
        std::env::var("VICTORY_PEEK_EVERY").ok().and_then(|v| v.trim().parse().ok()).filter(|&n| n > 0).unwrap_or(8)
    })
}

/// Whether dispatches of the program `hash` are peeked at.
pub(crate) fn wanted(hash: &str) -> bool {
    let list = listed();
    !list.is_empty() && list.iter().any(|h| h == hash)
}

/// The most bytes of one range logged: eight records of 32 bytes (run
/// water-peek-1 logged 64 and saw only two of the queries' four records).
const SHOWN: usize = 256;
/// The frames after its dispatch a written range is logged again.
const AGES: u64 = 4;

/// Written ranges kept for later looks: program, address, length, the frame
/// of the dispatch.
static WRITTEN: Mutex<Vec<(String, u64, u64, u64)>> = Mutex::new(Vec::new());

/// `len` bytes of title memory at `address` (at most [`SHOWN`]) as 32-bit
/// floats, and as hex words, or why not.
fn bytes(address: u64, len: u64) -> String {
    let n = (len as usize).min(SHOWN) & !3;
    if address == 0 || n == 0 {
        return "nothing".into();
    }
    if !crate::texture::committed(address as *const u8, n) {
        return "not committed".into();
    }
    let mut words = vec![0u32; n / 4];
    // SAFETY: `n` committed bytes of title memory; read unaligned, as the
    // title may place a view anywhere. Not noted by the read trap.
    crate::readtrap::quiet(|| unsafe {
        std::ptr::copy_nonoverlapping(address as *const u8, words.as_mut_ptr().cast::<u8>(), n)
    });
    let floats: Vec<String> = words.iter().map(|&w| format!("{}", f32::from_bits(w))).collect();
    let hex: Vec<String> = words.iter().map(|w| format!("{w:08x}")).collect();
    format!("f32 [{}] hex [{}]", floats.join(" "), hex.join(" "))
}

/// A dispatch of a listed program: `views` are its table views (kind,
/// slot, title range, whether it writes).
pub(crate) fn dispatch(hash: &str, groups: [u32; 3], views: &[(String, Option<(u64, u64)>, bool)]) {
    let frame = crate::queue::presented();
    crate::readtrap::flush();
    let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    // What earlier dispatches wrote, now.
    written.retain(|(program, address, len, at)| {
        let age = frame.saturating_sub(*at);
        if age > AGES {
            return false;
        }
        if age > 0 && program == hash {
            tracing::info!(
                "peek {program} written at frame {at}, {age} frame(s) later: {address:#x}+{len}: {}",
                bytes(*address, *len)
            );
        }
        true
    });
    if !frame.is_multiple_of(every()) {
        return;
    }
    let mut lines = Vec::with_capacity(views.len());
    for (what, range, writes) in views {
        match range {
            Some((address, len)) => {
                lines.push(format!("{what} {address:#x}+{len}: {}", bytes(*address, *len)));
                if *writes && !written.iter().any(|w| w.1 == *address && w.3 == frame) {
                    written.push((hash.to_owned(), *address, *len, frame));
                    // Who touches the result afterwards (`VICTORY_READ_TRAP=1`).
                    crate::readtrap::watch_range(*address, *len, format!("peek {hash} {what} written at frame {frame}"));
                }
            }
            None => lines.push(format!("{what}: not a buffer")),
        }
    }
    tracing::info!("peek {hash} frame {frame} dispatch {groups:?}: {}", lines.join(" | "));
}
