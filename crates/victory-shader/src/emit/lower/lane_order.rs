//! Which console thread a host thread is, in a compute program that relabels its threads.
//!
//! A program that reads other lanes (`v_mbcnt`, `v_readlane`, DPP, `ds_swizzle`, a lane mask
//! as data) needs each thread's host lane to be its console lane, so its thread id is
//! relabelled ([`Lower::thread_id`]): its flat id becomes its wave's run of ids plus its host
//! lane. The console fills its waves with runs of consecutive flat ids, so the run could be
//! taken from where the wave starts: its first lane's flat id rounded down to the wave size.
//! That gives every thread its own id only while each host wave holds such a run.
//!
//! NVIDIA does not always fill waves that way. Upstream VIctory pull request #2126
//! (0xkn0wh3r3) measured an RTX 5070 Ti (driver 621.24, the generation of our RTX 5080): 2-D
//! groups 24, 32 or 64 wide, or not a power of two wide, go to waves in 16 x 2 tiles (a 32 x 2
//! group: wave 0 holds ids 0-15 and 32-47, wave 1 16-31 and 48-63), so two waves rounded to
//! one base, and a program storing at its own id stored 32 of 64 ids (32 x 8: 128 of 256;
//! 24 x 8: 128 of 192; 12 x 12: 96 of 144; 10 x 10: 68 of 100), each of those twice; 1-D,
//! 8 x 8 and 16 x 16 groups were in rows. XCL's notes report 2 x 2 quads on an RX 9070.
//!
//! So a group of more than one row takes its runs by ticket ([`Lower::console_flat`]): every
//! thread zeroes an LDS dword of ours, the group meets, the first lane of each full wave adds
//! the wave's size and the wave takes what it found; the group's one partial wave (its last
//! threads, which hosts put in lanes from 0, as the PR's probe found) takes the last run. 1-D
//! groups keep the rounding, which every host measured fills in order. Exact wherever the
//! console's own waves are runs (always); the cost is a group barrier and an LDS atomic per
//! wave in the entry block, and one dword of LDS. `VICTORY_LANE_TICKET=0` rounds in every
//! group, as before; the switch is part of the shader cache's key ([`LANE_ORDER_SWITCHES`]).
//!
//! shortcut: the console wave64 programs split in two host waves (`wave_base`) take their
//! ticket without the partial-wave rule: a group that is not a multiple of 32 threads may give
//! its partial host wave a run that is not the last.

use super::Lower;
use crate::emit::bitcode::{Attr, Bin, Rmw, V, pred};
use crate::emit::shader::flags;

/// The environment variables of this module, for the shader cache's key.
pub const LANE_ORDER_SWITCHES: [&str; 1] = ["VICTORY_LANE_TICKET"];

/// Whether groups of several rows take their runs of ids by ticket: unless
/// `VICTORY_LANE_TICKET=0`.
fn ticket_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_TICKET.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os(LANE_ORDER_SWITCHES[0]).is_none_or(|v| v != "0"))
}

#[cfg(test)]
thread_local! {
    /// A test's choice for [`ticket_on`], for its thread only.
    pub(crate) static TEST_TICKET: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether a relabelling program of a group of `threads` takes its ids by ticket (an LDS
/// dword of ours): a group of more than one row.
pub(super) fn needs_ticket(threads: [u32; 3]) -> bool {
    (threads[1] > 1 || threads[2] > 1) && ticket_on()
}

impl Lower<'_> {
    /// This thread's console flat id, so that its host lane is its console lane: its wave's
    /// run of ids plus its lane index; made once, in the entry block (see the module's
    /// documentation).
    pub(super) fn console_flat(&mut self) -> V {
        if let Some(f) = self.console_flat {
            return f;
        }
        let [x, y, z] = self.s.threads.expect("compute");
        let (e, i32t) = (self.s.entry, self.s.t.i32);
        self.s.flags |= flags::WAVE_OPS;
        let wave = self.s.wave_size.unwrap_or(32);
        let lane = self.s.op(e, "waveGetLaneIndex", Attr::ReadOnly, i32t, 111, &[]);
        let base = match self.ticket {
            None => {
                let flat = self.s.op(e, "flattenedThreadIdInGroup.i32", Attr::ReadNone, i32t, 96, &[]);
                let first = self.s.op(e, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[flat]);
                let mask = self.s.m.i32(!(wave - 1));
                self.s.m.bin(e, Bin::And, first, mask)
            }
            Some(slot) => {
                let lds = self.s.lds();
                let k = self.s.m.i32(slot);
                let zero = self.s.m.i32(0);
                let ptr = self.s.m.element(e, lds, k);
                // Every thread zeroes it before any wave takes from it.
                self.s.m.store(e, ptr, zero);
                self.group_sync(e);
                // The wave's live lanes, from its ballot.
                let on = self.s.m.bool(true);
                let four = self.s.m.named_struct("dx.types.fouri32", vec![i32t; 4]);
                let ballot = self.s.op(e, "waveActiveBallot", Attr::NoUnwind, four, 116, &[on]);
                let mut live = zero;
                for word in 0..wave.div_ceil(32) {
                    let w = self.s.m.extract(e, ballot, word);
                    // countBits (dx.op 31)
                    let n = self.s.op(e, "unaryBits.i32", Attr::ReadNone, i32t, 31, &[w]);
                    live = self.s.m.bin(e, Bin::Add, live, n);
                }
                let wk = self.s.m.i32(wave);
                let full = self.s.m.cmp(e, pred::EQ, live, wk);
                let first = self.s.m.cmp(e, pred::EQ, lane, zero);
                let takes = self.s.m.bin(e, Bin::And, first, full);
                let add = self.s.m.select(e, takes, wk, zero);
                let ptr = self.s.m.element(e, lds, k);
                let old = self.s.m.atomic(e, Rmw::Add, ptr, add);
                let taken = self.s.op(e, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[old]);
                let last = self.s.m.i32((x * y * z) / wave * wave);
                self.s.m.select(e, full, taken, last)
            }
        };
        let f = self.s.m.bin(e, Bin::Add, base, lane);
        self.console_flat = Some(f);
        f
    }
}
