//! The Artificial UMA: the title's memory as the system tier, the card's
//! memory as a managed cache in front of it, and one place that knows where
//! our memory is and how full the card is. Design and the measurements behind
//! it: `docs/artificial-uma.md`.
//!
//! Stage 1 (this): the answers of the hardware ([`caps`]), our memory by
//! purpose and place ([`ledger`]), one reading of the budget with a pressure
//! state and the residency waits by purpose ([`budget`]), and no residency
//! wait for memory only later lists can name ([`skip_private_waits`]).
//! Counting and reporting are always on and change nothing; what changes
//! behaviour is behind `VICTORY_UMA=1`.

pub(crate) mod budget;
pub(crate) mod caps;
pub(crate) mod dma;
pub(crate) mod ledger;

pub(crate) use ledger::{Place, Purpose};

/// `VICTORY_UMA=1`: the memory manager's changes of behaviour (off by
/// default until measured; the counting and the report are on regardless).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_UMA"))
}

/// With [`on`]: memory only later lists can name ([`Purpose::private`]) is
/// made resident by its creation, without `CREATE_NOT_RESIDENT`, and not
/// waited for (`VICTORY_UMA_NO_WAIT=0`: waited for as before).
///
/// In the run of 2026-11-27 the waits for new memory took 27 s of 5 minutes
/// (31,000 `MakeResident` calls, the longest 1,031 ms) and the waits for its
/// mapping on a queue of their own 4.7 s (19,000, the longest 177 ms), on
/// the threads that prepare and record lists. Those waits exist because a
/// list already in the air read a descriptor slot that showed a texture in a
/// new block before the block was mapped (device lost, run n08); a copy
/// source made for a list being recorded is named by no slot and by no list
/// sent before it, and the system makes lists sent after its creation wait
/// for its mapping themselves.
pub(crate) fn skip_private_waits() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on() && std::env::var_os("VICTORY_UMA_NO_WAIT").is_none_or(|v| v != "0"))
}

/// From the once-a-second sweep: a reading of the budget, and the report
/// every ten seconds (`VICTORY_UMA_REPORT=0`: none).
pub(crate) fn tick(memory: Option<[u64; 4]>) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    static REPORTED: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.swap(now, Ordering::Relaxed);
    budget::note(memory, if last == 0 { 0 } else { now - last });
    static REPORT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *REPORT.get_or_init(|| std::env::var_os("VICTORY_UMA_REPORT").is_none_or(|v| v != "0"))
        && now >= REPORTED.load(Ordering::Relaxed) + 10_000
    {
        REPORTED.store(now, Ordering::Relaxed);
        budget::report();
    }
}
