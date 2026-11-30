//! One reading of the card's memory budget for everything that decides where
//! memory goes, with a pressure state, and the waits for residency by what
//! the memory was for.
//!
//! The system's budget for this process is not the card's size and not
//! fixed: 7,189 MB at the start of the 2026-11-27 run, 6,703 MB from the
//! first world frame (other processes and the compositor take the rest). A
//! process over its budget has its memory moved to the PC's by the system,
//! whichever memory it picks, and every new allocation's `MakeResident`
//! waits while the system makes that room: in that run 31,000 waits took
//! 27 s of 5 minutes, the longest 1,031 ms, with the process at 7,642 MB
//! of 6,924. What a residency priority does there was measured before
//! (bug journal, s2-spillprio): texture blocks at the lowest priority did
//! not keep the card copies of title buffers on the card. So the rule here
//! is to stay under the budget, not to pick what the system moves.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use super::ledger::{self, PURPOSES, Place, Purpose};

/// How full the card's memory is against the target (the budget less a
/// margin, [`target`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
#[repr(u8)]
pub(crate) enum Pressure {
    /// Under 85 % of the target.
    Normal,
    /// From 85 % of the target: nothing speculative is made on the card.
    Elevated,
    /// Over the target: nothing new on the card but what must be.
    Critical,
    /// Over the system's budget itself: the system is moving our memory.
    Over,
}

impl Pressure {
    fn name(self) -> &'static str {
        match self {
            Pressure::Normal => "normal",
            Pressure::Elevated => "elevated",
            Pressure::Critical => "critical",
            Pressure::Over => "OVER BUDGET",
        }
    }
}

/// The last reading: budget, in use (the process, as the system counts it),
/// and the PC memory shared with the card: budget, in use.
static LAST: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static PRESSURE: AtomicU8 = AtomicU8::new(Pressure::Normal as u8);
/// Milliseconds spent over the budget, and readings over it, since the start.
static OVER: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// The highest use seen against the budget then, in MB of each.
static WORST: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The margin kept under the system's budget: 4 % of it, at least 256 MB.
/// The budget moves by hundreds of MB when other processes take memory
/// (486 MB at the first world frame on the 4060), and what the driver makes
/// for us (pipelines, the swap chain's buffers) is not ours to count ahead.
pub(crate) fn margin(budget: u64) -> u64 {
    (budget / 25).max(256 << 20)
}

/// The bytes of the card's memory we aim to stay under.
pub(crate) fn target(budget: u64) -> u64 {
    budget.saturating_sub(margin(budget))
}

/// With `VICTORY_UMA=1`: whether `bytes` more of the card's memory keep the
/// process at or under the target, by the reading `memory` (`[budget, used,
/// ..]` from `Host::video_memory`). `None` with the switch off or without a
/// reading: the caller's own rule then.
///
/// The callers' own rules let the card fill to 97 % of the budget (card
/// copies of title buffers, title memory by address) with no margin for what
/// is made without a test (render targets, the driver's own), and the budget
/// itself moves: the run of 2026-11-27 stood at 6,812 MB of 6,776, 6,403 of
/// them ours. The system then moves our memory to the PC's, and each new
/// allocation waits while it does.
pub(crate) fn admits(memory: Option<[u64; 4]>, bytes: u64) -> Option<bool> {
    if !super::on() {
        return None;
    }
    let [budget, used, ..] = memory?;
    if budget == 0 {
        return None;
    }
    Some(used.saturating_add(bytes) <= target(budget))
}

/// The card's memory kept for everything but the textures the title fills,
/// at least: `VICTORY_UMA_CARD_RESERVE_MB`, 4,096 by default.
///
/// Measured on the RTX 4060 (Series S at 1080p, rays on), once in the
/// world: in run C (2026-11-27 17:55) render targets 1,282 MB, card copies
/// of title buffers 959 MB, our other card buffers 328 MB, arenas 144 MB and
/// 732 MB the driver and objects not counted hold: 3,445 MB; the texture
/// queue had taken 4,160 MB of blocks while the world loaded, before most
/// of those were made, and the card stood 800 MB past its budget for six
/// minutes (frames of 170 to 1,800 ms, up to 1.2 s of them on the card).
/// With a floor of 3,584 (run D, 18:08) the textures stopped at 3,584 MB
/// and the rest grew to 3,730 MB (arenas 464, targets 1,273, other 324, not
/// counted 689): still 500 MB past the budget. Textures on the card are
/// not moved out again yet, so their room must be right when they come.
fn reserve_floor() -> u64 {
    static MB: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MB.get_or_init(|| {
        std::env::var("VICTORY_UMA_CARD_RESERVE_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(4096)
    }) << 20
}

/// The budget the texture cap reckons with: the one read now, and at most
/// 93 hundredths of the first one read ([`FIRST`]), which is the budget
/// before the world. The system lowers it as the world loads, while the
/// texture queue is filling the card by the higher one: 7,189 MB to
/// 6,700-6,800 in runs C and D (6 to 7 %, with a dip to 6,385 in D) and to
/// 6,703-6,924 in the probe run.
/// `VICTORY_UMA_CAUTIOUS=<percent>` (93 unless given; 95 from 7fde99f
/// until GPU hangs (0x887A0006) came with it in three runs of 2026-11-28 and
/// none of the five long runs before it; the reasoning that was:
/// with idle textures let go past the cap, `resource::let_go_idle`, the card
/// need not be held as far under its first budget).
fn cautious_budget(budget: u64) -> u64 {
    static PERCENT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let percent = *PERCENT.get_or_init(|| {
        std::env::var("VICTORY_UMA_CAUTIOUS").ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|p| (80..=100).contains(p)).unwrap_or(93)
    });
    let first = FIRST.load(Ordering::Relaxed);
    if first == 0 { budget } else { budget.min(first / 100 * percent) }
}

/// The first budget read ([`note`]); 0 before.
static FIRST: AtomicU64 = AtomicU64::new(0);

/// With `VICTORY_UMA=1`: the most bytes of texture blocks in the card's
/// memory, by the reading `memory`: the target less the room kept for
/// everything else ([`reserve`]). `None` with the switch off or without a
/// reading.
pub(crate) fn texture_card_cap(memory: Option<[u64; 4]>) -> Option<u64> {
    if !super::on() {
        return None;
    }
    let [budget, used, ..] = memory?;
    if budget == 0 {
        return None;
    }
    let (bytes, _) = ledger::totals();
    let textures = bytes[Place::Card as usize][Purpose::Texture as usize];
    let others = used.saturating_sub(textures);
    let peak = PEAK_OTHERS.fetch_max(others, Ordering::Relaxed).max(others);
    let loaded = bytes[Place::Card as usize][Purpose::TitleBufferCard as usize] >= LOADED;
    Some(target(cautious_budget(budget)).saturating_sub(reserve(others, peak, loaded, reserve_floor())))
}

/// The most the card's memory other than texture blocks held at a reading
/// of [`texture_card_cap`].
static PEAK_OTHERS: AtomicU64 = AtomicU64::new(0);

/// Card copies of title buffers of so many bytes mean the world is loaded:
/// they are made in one burst at its first frame (896 to 984 MB of them on
/// the 4060 in runs G and H), with its render targets.
const LOADED: u64 = 256 << 20;

/// Room the card's memory other than textures may still grow by once the
/// world is loaded: its render targets grew by 280 MB over eight minutes
/// of run H (2026-11-27 18:57), the rest by 510 MB in all. Title memory by
/// address grows more with rays on (144 to 976 MB in run G), but it is made
/// only under the target (`admits`) and goes to the PC's memory past it.
const GROWTH: u64 = 768 << 20;

/// [`GROWTH`] as used: `VICTORY_UMA_GROWTH_MB` (768 unless given; 512 from
/// 7fde99f until the GPU hangs of 2026-11-28, see [`cautious_budget`]). Run
/// CBFUSn (2026-11-28, driving through open country): textures 2,496 MB on
/// the card and 5,184 MB in the PC's memory (read over PCIe x8) while the
/// card stood 1 GB under its target; idle textures now go past the cap.
fn growth() -> u64 {
    static MB: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MB.get_or_init(|| {
        std::env::var("VICTORY_UMA_GROWTH_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(GROWTH >> 20).min(GROWTH >> 18)
    }) << 20
}

/// The room kept on the card for all but the textures the title fills:
/// [`reserve_floor`] until the world is loaded (`loaded`), as what it will
/// hold is not made yet; after, the most it held (`peak`, or `others` now)
/// and [`GROWTH`]. Run H (rays off) ended with 840 MB of the card idle under
/// the floor while textures of buildings and people waited.
fn reserve(others: u64, peak: u64, loaded: bool, floor: u64) -> u64 {
    if loaded { others.max(peak) + growth() } else { others.max(floor) }
}

/// [`texture_card_cap`] by the last reading ([`note`], once a second),
/// without asking the system: for questions asked with locks held.
pub(crate) fn texture_card_cap_last() -> Option<u64> {
    let [budget, used, shared_budget, shared_used] = LAST.each_ref().map(|v| v.load(Ordering::Relaxed));
    if budget == 0 {
        return None;
    }
    // (`used` is up to a second old and the texture blocks are counted now:
    // what the others hold is read low while textures come fast, which the
    // reserve floor covers.)
    texture_card_cap(Some([budget, used, shared_budget, shared_used]))
}


/// The state for `used` of `budget`, given the state before (hysteresis: a
/// state is left only 3 % of the target below where it was entered, so a
/// use that hovers at a line does not flip the rules every second).
pub(crate) fn next(was: Pressure, budget: u64, used: u64) -> Pressure {
    if budget == 0 {
        return Pressure::Normal;
    }
    let target = target(budget);
    let pct = |p: u64| target / 100 * p;
    let entered = if used > budget {
        Pressure::Over
    } else if used > target {
        Pressure::Critical
    } else if used > pct(85) {
        Pressure::Elevated
    } else {
        Pressure::Normal
    };
    if entered >= was {
        return entered;
    }
    // Going down: only once clearly below the line of the state it leaves.
    let line = match was {
        Pressure::Over => budget,
        Pressure::Critical => target,
        Pressure::Elevated => pct(85),
        Pressure::Normal => return entered,
    };
    if used + pct(3) < line { entered } else { was }
}

/// Takes a reading (`[budget, used, shared budget, shared used]`, from
/// `Host::video_memory`) and moves the state. Called once a second by the
/// sweep; `ms` is the time since the last reading.
pub(crate) fn note(memory: Option<[u64; 4]>, ms: u64) {
    let Some(m) = memory else { return };
    for (slot, v) in LAST.iter().zip(m) {
        slot.store(v, Ordering::Relaxed);
    }
    let [budget, used, ..] = m;
    if budget > 0 {
        let _ = FIRST.compare_exchange(0, budget, Ordering::Relaxed, Ordering::Relaxed);
    }
    let was = pressure();
    let now = next(was, budget, used);
    PRESSURE.store(now as u8, Ordering::Relaxed);
    if now == Pressure::Over {
        OVER[0].fetch_add(ms, Ordering::Relaxed);
        OVER[1].fetch_add(1, Ordering::Relaxed);
        if used.saturating_sub(budget) >> 20 > WORST[0].load(Ordering::Relaxed).saturating_sub(WORST[1].load(Ordering::Relaxed)) {
            WORST[0].store(used >> 20, Ordering::Relaxed);
            WORST[1].store(budget >> 20, Ordering::Relaxed);
        }
    }
    if now != was {
        let ours = ledger::bytes_in(Place::Card);
        let text = format!(
            "uma: the card's memory went from {} to {}: {} MB in use of a budget of {} MB (target {} MB); {} MB of it counted as ours, {} MB not (driver, swap chain, objects not counted)",
            was.name(),
            now.name(),
            used >> 20,
            budget >> 20,
            target(budget) >> 20,
            ours >> 20,
            used.saturating_sub(ours) >> 20
        );
        if now > was && now >= Pressure::Critical {
            tracing::warn!("{text}");
        } else {
            tracing::info!("{text}");
        }
    }
}

pub(crate) fn pressure() -> Pressure {
    match PRESSURE.load(Ordering::Relaxed) {
        0 => Pressure::Normal,
        1 => Pressure::Elevated,
        2 => Pressure::Critical,
        _ => Pressure::Over,
    }
}

/// Waits for residency by purpose: times, microseconds, the longest; for
/// `MakeResident` ([`Wait::Resident`]) and for the mapping
/// ([`Wait::Mapped`]). And the waits left out for private memory.
static WAITS: [[[AtomicU64; 3]; PURPOSES]; 2] = [const { [const { [const { AtomicU64::new(0) }; 3] }; PURPOSES] }; 2];
static SKIPPED: [AtomicU64; PURPOSES] = [const { AtomicU64::new(0) }; PURPOSES];

#[derive(Clone, Copy)]
pub(crate) enum Wait {
    Resident = 0,
    Mapped = 1,
}

pub(crate) fn waited(purpose: Purpose, wait: Wait, us: u64) {
    let w = &WAITS[wait as usize][purpose as usize];
    w[0].fetch_add(1, Ordering::Relaxed);
    w[1].fetch_add(us, Ordering::Relaxed);
    w[2].fetch_max(us, Ordering::Relaxed);
}

pub(crate) fn skipped(purpose: Purpose) {
    SKIPPED[purpose as usize].fetch_add(1, Ordering::Relaxed);
}

/// The report, every ten seconds from the sweep: where the card's memory
/// stands, ours by purpose in both places, and the residency waits since
/// the last report by purpose (the longest since the start).
pub(crate) fn report() {
    let [budget, used, shared_budget, shared_used] = LAST.each_ref().map(|v| v.load(Ordering::Relaxed));
    let (bytes, objects) = ledger::totals();
    let mb = |b: u64| b >> 20;
    let mut card = String::new();
    let mut pc = String::new();
    for p in Purpose::ALL {
        for (place, out) in [(Place::Card, &mut card), (Place::Pc, &mut pc)] {
            let (b, n) = (bytes[place as usize][p as usize], objects[place as usize][p as usize]);
            if n > 0 {
                out.push_str(&format!("{} {} MB in {n}, ", p.name(), mb(b)));
            }
        }
    }
    let ours_card = ledger::bytes_in(Place::Card);
    // At the launchers' default level (warnings) when the card is at or past
    // its target, where the breakdown is what is needed.
    let hot = pressure() >= Pressure::Critical;
    let line = format!(
        "uma: the card {}: {} MB in use of {} (target {}); ours counted {} MB: {}not counted {} MB. The PC's memory shared with the card: {} MB of {}; ours counted {} MB: {}. Over the budget since the start: {:.1} s in {} readings, the worst {} MB of {}",
        pressure().name(),
        mb(used),
        mb(budget),
        mb(target(budget)),
        mb(ours_card),
        card,
        mb(used.saturating_sub(ours_card)),
        mb(shared_used),
        mb(shared_budget),
        mb(ledger::bytes_in(Place::Pc)),
        pc.trim_end_matches(", "),
        OVER[0].load(Ordering::Relaxed) as f64 / 1000.0,
        OVER[1].load(Ordering::Relaxed),
        WORST[0].load(Ordering::Relaxed),
        WORST[1].load(Ordering::Relaxed),
    );
    if hot {
        tracing::warn!("{line}");
    } else {
        tracing::info!("{line}");
    }
    // Waits since the last report.
    static SEEN: [[[AtomicU64; 2]; PURPOSES]; 2] = [const { [const { [const { AtomicU64::new(0) }; 2] }; PURPOSES] }; 2];
    let mut text = String::new();
    let mut total = 0u64;
    for (kind, name) in [(Wait::Resident, "resident"), (Wait::Mapped, "mapped")] {
        for p in Purpose::ALL {
            let w = &WAITS[kind as usize][p as usize];
            let s = &SEEN[kind as usize][p as usize];
            let (n, us, most) = (w[0].load(Ordering::Relaxed), w[1].load(Ordering::Relaxed), w[2].load(Ordering::Relaxed));
            let (dn, dus) = (n - s[0].swap(n, Ordering::Relaxed), us - s[1].swap(us, Ordering::Relaxed));
            if dn > 0 {
                total += dus;
                text.push_str(&format!("{name} {} {dn} times {:.1} ms (longest ever {:.1}), ", p.name(), dus as f64 / 1000.0, most as f64 / 1000.0));
            }
        }
    }
    let skipped: Vec<String> = Purpose::ALL
        .iter()
        .filter_map(|&p| {
            let n = SKIPPED[p as usize].load(Ordering::Relaxed);
            (n > 0).then(|| format!("{} {n}", p.name()))
        })
        .collect();
    let line = format!(
        "uma: waits for residency in the last ten seconds: {:.1} ms in all; {}not waited for since the start (private memory, VICTORY_UMA_NO_WAIT): {}",
        total as f64 / 1000.0,
        text,
        if skipped.is_empty() { "none".to_owned() } else { skipped.join(", ") },
    );
    // A tenth of the ten seconds or more spent waiting is worth a warning.
    if total >= 1_000_000 {
        tracing::warn!("{line}");
    } else {
        tracing::info!("{line}");
    }
    if let Some(line) = super::dma::report() {
        tracing::info!("{line}");
    }
    if ledger::untracked() > 0 {
        tracing::info!("uma: {} objects could not be counted", ledger::untracked());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    #[test]
    fn the_margin_is_four_percent_and_at_least_256_mb() {
        assert_eq!(margin(4 * GB), 256 << 20);
        assert_eq!(margin(25 * GB), GB);
    }

    #[test]
    fn the_reserve_is_the_floor_until_the_world_is_loaded() {
        const MB: u64 = 1 << 20;
        let floor = 4096 * MB;
        // While loading, the others are few: the floor holds their room.
        assert_eq!(reserve(600 * MB, 600 * MB, false, floor), floor);
        assert_eq!(reserve(5000 * MB, 5000 * MB, false, floor), 5000 * MB);
        // Run H once loaded: 2,427 MB of others, 840 MB of the card idle under the floor.
        assert_eq!(reserve(2427 * MB, 2427 * MB, true, floor), 2427 * MB + growth());
        // The most they held counts, not what they hold for a moment.
        assert_eq!(reserve(3000 * MB, 3216 * MB, true, floor), 3216 * MB + growth());
    }

    #[test]
    fn states_go_up_at_once_and_down_with_a_gap() {
        let budget = 7000 << 20;
        let target = target(budget);
        assert_eq!(next(Pressure::Normal, budget, target / 2), Pressure::Normal);
        assert_eq!(next(Pressure::Normal, budget, target / 100 * 90), Pressure::Elevated);
        assert_eq!(next(Pressure::Normal, budget, target + 1), Pressure::Critical);
        assert_eq!(next(Pressure::Normal, budget, budget + 1), Pressure::Over);
        // Just under the budget: still over, until 3 % of the target below it.
        assert_eq!(next(Pressure::Over, budget, budget - 1), Pressure::Over);
        assert_eq!(next(Pressure::Over, budget, budget - target / 100 * 4), Pressure::Critical);
        assert_eq!(next(Pressure::Elevated, budget, target / 100 * 84), Pressure::Elevated);
        assert_eq!(next(Pressure::Elevated, budget, target / 100 * 80), Pressure::Normal);
        assert_eq!(next(Pressure::Critical, 0, 5), Pressure::Normal);
    }
}
