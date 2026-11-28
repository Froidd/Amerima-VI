//! The pass that uploads textures picked by index, on a thread of its own
//! (`VICTORY_HEAP_WORKER=1`; off by default; needs `VICTORY_LATE_WAIT`).
//!
//! [`crate::draw::State::heap_textures`] runs on whichever thread translates
//! the frame's first list with a shader that picks textures by index: it
//! asks what of each due texture is mapped, makes the host texture, makes a
//! staging buffer and records the copy, up to 250 ms of a frame while a
//! backlog waits, and the submission waits for that list. In run EJFJB3
//! (2026-11-28, RTX 4060) it took 17.5 ms a frame (median), 30.5 at the
//! 90th percentile. With the switch the frame's pass runs here, and the
//! translating thread only wakes it.
//!
//! After fxceless/victory-fork d4a528b (its pull request #1007, measured
//! there +40 % world frames in the heaviest area), fitted to this tree:
//! - the uploads are recorded into a host list of ours, which the next
//!   submission of the title's runs ahead of its own lists ([`take_ready`]):
//!   texture states are settled by submission order, as between any two
//!   lists;
//! - a slot shows a new texture when the list that uploads it has run:
//!   this tree's `VICTORY_SHOW_AFTER` (`HostHeap::texture_slot_show_after`)
//!   ties it to that list, which here is ours, so the source's publishing at
//!   submission is not needed;
//! - a title texture the pass works on is held ([`crate::resource::hold`]),
//!   and so is the title's heap;
//! - the passes before the title's decoration bake, and the first early
//!   pass, still run on the translating thread; the worker makes way for
//!   them ([`urgent`]);
//! - not taken from the source: detiling on this thread ahead of the
//!   submission (this tree's texture refresh differs); the submission
//!   detiles what the list uploads, as for any list.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};

use crate::descriptor::Heap;
use crate::host::HostList;
use crate::object::This;

/// Whether the pass runs on its own thread.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_WORKER").is_some_and(|v| v == "1")) && crate::host::late()
}

thread_local! {
    /// This thread is the worker.
    static WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the calling thread is the worker (the pass then holds the title
/// textures it works on, and makes way when asked).
pub(crate) fn on_this_thread() -> bool {
    WORKER.get()
}

/// For the frame line, since the last one: nanoseconds the worker was at
/// work, passes, and lists handed to submissions.
pub(crate) static STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Holds a reference to a title heap.
struct HeldHeap(This);
// SAFETY: a reference counted title object, of which only the count and the
// parts behind locks are touched.
unsafe impl Send for HeldHeap {}

impl HeldHeap {
    fn new(heap: &Heap) -> Self {
        let this: This = std::ptr::from_ref(heap).cast();
        crate::object::add_ref(this);
        HeldHeap(this)
    }

    /// The heap, for as long as this holds it (the caller keeps `self`
    /// alive while it uses what this gives).
    fn heap(&self) -> &'static Heap {
        crate::descriptor::heap(self.0)
    }
}

impl Drop for HeldHeap {
    fn drop(&mut self) {
        crate::object::release_boxed::<Heap>(self.0);
    }
}

/// A closed upload list for the next submission.
struct Ready {
    list: HostList,
    _heap: HeldHeap,
}
// SAFETY: D3D12 objects are free-threaded; the list is closed and touched by
// nobody until it is taken out.
unsafe impl Send for Ready {}

static READY: Mutex<Vec<Ready>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The upload lists ready now, for the submission about to be made, which
/// runs them ahead of its own lists. Called by the thread that submits.
pub(crate) fn take_ready() -> Vec<HostList> {
    // (Asked without the lock by every submission of a run without it.)
    if JOB.get().is_none() {
        return Vec::new();
    }
    let ready = std::mem::take(&mut *lock(&READY));
    STATS[2].fetch_add(ready.len() as u64, Relaxed);
    ready.into_iter().map(|r| r.list).collect()
}

/// The heap the next pass is over, and what wakes the worker.
struct Job {
    heap: Mutex<Option<HeldHeap>>,
    wake: Condvar,
}

static JOB: OnceLock<Job> = OnceLock::new();
/// Held by whoever runs a pass while the worker exists.
static PASS: Mutex<()> = Mutex::new(());
/// A translating thread waits for [`PASS`].
static URGENT: AtomicBool = AtomicBool::new(false);

/// A pass over `heap` is due. False if there is no worker: the caller runs
/// the pass itself.
pub(crate) fn kick(heap: &Heap) -> bool {
    if !on() {
        return false;
    }
    static STARTED: OnceLock<bool> = OnceLock::new();
    let started = *STARTED.get_or_init(|| {
        JOB.get_or_init(|| Job { heap: Mutex::new(None), wake: Condvar::new() });
        match std::thread::Builder::new().name("victory-heap".into()).spawn(worker) {
            Ok(_) => {
                tracing::info!("textures picked by index are uploaded by a thread of their own (VICTORY_HEAP_WORKER=1)");
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "no thread for textures picked by index: they are uploaded as before");
                false
            }
        }
    });
    let Some(job) = JOB.get().filter(|_| started) else {
        return false;
    };
    *lock(&job.heap) = Some(HeldHeap::new(heap));
    job.wake.notify_one();
    true
}

/// Takes the pass from the worker for the caller, which cannot wait for a
/// later submission (the decoration bake, the first early pass). `None`
/// without a worker: passes then run where they are asked, as before.
pub(crate) fn urgent() -> Option<MutexGuard<'static, ()>> {
    JOB.get()?;
    if let Ok(pass) = PASS.try_lock() {
        return Some(pass);
    }
    URGENT.store(true, Relaxed);
    let pass = lock(&PASS);
    URGENT.store(false, Relaxed);
    Some(pass)
}

/// Whether the worker is to stop where it is ([`urgent`]).
pub(crate) fn make_way() -> bool {
    URGENT.load(Relaxed)
}

fn worker() {
    WORKER.set(true);
    crate::cores::keep_many_on_fast_cores("victory-heap");
    let Some(job) = JOB.get() else {
        return;
    };
    loop {
        let held = {
            let mut next = lock(&job.heap);
            loop {
                match next.take() {
                    Some(heap) => break heap,
                    None => next = job.wake.wait(next).unwrap_or_else(|e| e.into_inner()),
                }
            }
        };
        let started = std::time::Instant::now();
        {
            let _pass = lock(&PASS);
            let heap = held.heap();
            if let (Some(host), Some(list)) = (heap.host(), crate::list::fresh_list()) {
                let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::draw::State::heap_textures(&list, heap, host, None);
                }));
                if ran.is_err() {
                    crate::host::fail(format_args!("the thread that uploads textures picked by index panicked"));
                }
                list.close();
                lock(&READY).push(Ready { list, _heap: held });
                STATS[1].fetch_add(1, Relaxed);
            }
        }
        STATS[0].fetch_add(started.elapsed().as_nanos() as u64, Relaxed);
        // Whoever wants the pass now has it first.
        while make_way() {
            std::thread::yield_now();
        }
    }
}

/// For the frame lines (`crate::host`): what the worker did per frame.
pub(crate) fn line(frames: f64) {
    if JOB.get().is_none() {
        return;
    }
    let [busy, passes, lists] = std::array::from_fn::<f64, 3, _>(|i| STATS[i].swap(0, Relaxed) as f64 / frames.max(1.0));
    tracing::info!(
        "textures picked by index, their own thread (VICTORY_HEAP_WORKER), per frame: {:.1} ms at work in {passes:.1} passes; {lists:.1} upload lists run ahead of the title's",
        busy / 1e6
    );
}
