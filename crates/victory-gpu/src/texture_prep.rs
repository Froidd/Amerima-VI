//! Textures picked by index made ready on worker threads.
//!
//! The pass of textures picked by index (`State::heap_textures` in
//! `draw.rs`) made each slot's host texture and staging buffer on the
//! thread that records the frame, and the staging buffer was detiled at
//! the submission of the list that uploads it, on the submitting thread:
//! some 1.2 ms a slot, and 11,000-26,000 slots due through the opening
//! (runs `skin4`-`skin7`, 2026-11-25), so the pass stopped at its time
//! budget after a few hundred slots a frame and the frame paid for it.
//!
//! Here the slow part runs on worker threads: the pass hands a due slot's
//! view to [`submit`] and goes on; a worker makes the host texture and its
//! staging buffer and detiles the memory into it
//! ([`crate::texture::prepare`]); a later pass finds the slot [`Ready`] and
//! only makes the host slot and records the copy, and the check at that
//! list's submission finds the memory unchanged. A slot written again while
//! a worker had it is prepared again (the write number is kept with it).
//!
//! shortcut: a texture prepared for a slot that is then written again, or
//! never taken, keeps its staging buffer until the next upload of it takes
//! it away (at most [`IN_FLIGHT`] of them).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};

use crate::descriptor::View;
use crate::object::This;

/// Whether the pass hands slots to the workers: `VICTORY_TEXTURE_WORKERS=1`
/// (off by default). Measured (2026-11-25, 600 s through the opening,
/// alone on the card): `speed-tex-base` (off) 585 ms a frame, 235 ms of it
/// in the pass; `speed-tex-prep` (on, prepared slots taken only when the
/// queue handed them) 404 ms and 67 ms, but the 512 slots out stayed taken
/// by prepared slots the queue did not hand, the backlog stayed at 3,000-
/// 9,000 and the cutscene's faces were black again; `speed-tex-prep2`
/// (prepared slots first) 726 ms and 160 ms: 228,000 preparations against
/// 56,000, slots the title writes again are prepared again whole, and
/// taking each on the frame thread still costs. What would lift it: a
/// texture prepared once per content (by memory and hash, not by slot
/// write), and the taking budgeted apart from the making.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_WORKERS").is_some_and(|v| v == "1"))
}

/// Worker threads; the frame's recording threads and the title keep the
/// rest of the cores.
const WORKERS: usize = 4;

/// Slots handed to the workers and not yet taken by a pass.
pub(crate) const IN_FLIGHT: usize = 2048;

/// Where a slot's preparation stands, for the write number the pass knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    /// Not handed to the workers (or handed for an older write).
    Not,
    /// A worker has it, or it waits for one.
    Pending,
    /// Prepared: the texture object the view shows, and whether a staging
    /// buffer was there already (a texture draws read through a table).
    Ready(usize, bool),
    /// Nothing to prepare: no texture of the title to fill.
    Empty,
}

struct Slots {
    /// By title slot: the write number handed, and how it stands.
    by_slot: HashMap<u32, (u64, State)>,
    /// What waits for a worker: slot, write number, the title's view.
    queue: VecDeque<(u32, u64, View)>,
}

static SLOTS: Mutex<Option<Slots>> = Mutex::new(None);
static WAKE: Condvar = Condvar::new();

/// Since the start: slots prepared, of them with nothing to fill, and the
/// microseconds the workers spent (for the frame line).
pub(crate) static PREPARED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn with<R>(f: impl FnOnce(&mut Slots) -> R) -> R {
    let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    f(slots.get_or_insert_with(|| Slots {
        by_slot: HashMap::new(),
        queue: VecDeque::new(),
    }))
}

/// How slot `index`'s preparation for write `write` stands.
pub(crate) fn state(index: u32, write: u64) -> State {
    with(|s| match s.by_slot.get(&index) {
        Some(&(w, state)) if w == write => state,
        _ => State::Not,
    })
}

/// The slots the workers are done with (prepared, or with nothing to
/// fill), with the write number each was handed for: a pass takes these
/// first, whatever the queue's order hands it (run `speed-tex-prep`,
/// 2026-11-25: prepared slots beyond the 4,096 a pass is handed waited
/// there, the [`IN_FLIGHT`] slots stayed taken, and the workers idled).
pub(crate) fn done() -> Vec<(u32, u64)> {
    with(|s| {
        s.by_slot
            .iter()
            .filter(|(_, (_, state))| matches!(state, State::Ready(..) | State::Empty))
            .map(|(&index, &(write, _))| (index, write))
            .collect()
    })
}

/// Slots handed to the workers and not taken back yet.
pub(crate) fn in_flight() -> usize {
    with(|s| s.by_slot.len())
}

/// Forgets slot `index` (taken by a pass, or written again): a texture
/// prepared for it and never uploaded keeps its staging buffer until its
/// next upload.
pub(crate) fn taken(index: u32) {
    with(|s| s.by_slot.remove(&index));
}

/// Hands slot `index` (write `write`, showing the title's `view`) to the
/// workers. False if [`IN_FLIGHT`] slots are out already.
pub(crate) fn submit(index: u32, write: u64, view: View) -> bool {
    start_workers();
    let handed = with(|s| {
        if s.by_slot.len() >= IN_FLIGHT && !s.by_slot.contains_key(&index) {
            return false;
        }
        s.by_slot.insert(index, (write, State::Pending));
        s.queue.push_back((index, write, view));
        true
    });
    if handed {
        WAKE.notify_one();
    }
    handed
}

fn start_workers() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        for n in 0..WORKERS {
            let spawned = std::thread::Builder::new()
                .name(format!("victory texture prep {n}"))
                .spawn(work);
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "a texture preparation thread was not started");
            }
        }
    });
}

fn work() {
    loop {
        let job = {
            let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = slots.as_mut().and_then(|s| s.queue.pop_front()) {
                    break job;
                }
                slots = WAKE.wait(slots).unwrap_or_else(|e| e.into_inner());
            }
        };
        let (index, write, view) = job;
        let started = std::time::Instant::now();
        let state = prepare(&view);
        PREPARED[0].fetch_add(1, Ordering::Relaxed);
        if state == State::Empty {
            PREPARED[1].fetch_add(1, Ordering::Relaxed);
        }
        PREPARED[2].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        with(|s| {
            // Kept only if the slot still waits for this write.
            if let Some(entry) = s.by_slot.get_mut(&index)
                && entry.0 == write
            {
                entry.1 = state;
            }
        });
    }
}

/// What a worker does with one view: the texture object it shows (a
/// placed view's texture is made), its host copy, its staging buffer
/// detiled.
fn prepare(view: &View) -> State {
    let placed = crate::descriptor::host::placed_texture(view);
    let resource = match placed.as_ref().unwrap_or(view) {
        View::Shader(resource, _) => *resource,
        _ => return State::Empty,
    };
    let Some(texture) = crate::resource::host_resource(resource as This) else {
        return State::Empty;
    };
    if !crate::texture::title_written(texture) {
        return State::Empty;
    }
    let tabled = crate::texture::is_staged(resource as This);
    if !tabled && !crate::texture::prepare(resource as This, texture) {
        return State::Empty;
    }
    State::Ready(resource, tabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slot is pending once handed, stands for the write it was handed
    /// for only, and is forgotten when taken.
    #[test]
    fn a_slot_stands_for_the_write_it_was_handed_for() {
        // Not handed to the workers: only the bookkeeping is tested.
        with(|s| {
            s.by_slot.insert(7, (3, State::Pending));
        });
        assert_eq!(state(7, 3), State::Pending);
        assert_eq!(state(7, 4), State::Not);
        assert_eq!(state(8, 3), State::Not);
        with(|s| {
            s.by_slot.insert(7, (3, State::Ready(0x1000, false)));
        });
        assert_eq!(state(7, 3), State::Ready(0x1000, false));
        assert!(done().contains(&(7, 3)));
        taken(7);
        assert!(!done().contains(&(7, 3)));
        assert_eq!(state(7, 3), State::Not);
    }
}
