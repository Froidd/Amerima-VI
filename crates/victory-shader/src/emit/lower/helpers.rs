//! A pixel shader's helper lanes in first-lane reads.
//!
//! On the console, whole-quad mode puts a pixel shader's helper lanes in EXEC, so a
//! waterfall loop (read the first lane's value with `v_readfirstlane_b32`, run the lanes
//! holding that value, take them out of EXEC, again while any is left) serves the helper
//! lanes too. On the host, wave operations leave helper lanes out (DXIL without
//! `WaveOpsIncludeHelperLanes`): once only helper lanes are left in such a loop,
//! `WaveReadLaneFirst` reads no lane, no lane's value matches, and the loop runs to the
//! iteration limit in each of them. Upstream VIctory pull request #1733 (moe-miau) found it
//! in a retail title's world: draws of 0.3 to 1.3 s each, until a submission passed the
//! host's 2 s limit and the device was lost (`DEVICE_HUNG`, about 200 s into the world).
//!
//! A helper lane takes its own value instead ([`Lower::helper_reads_own`]): it matches in the
//! first pass and leaves. What a helper lane computes only feeds derivatives of the lanes
//! beside it, and its stores are dropped already. Where the console's helper lane would
//! have read another lane's value outside a waterfall, it now reads its own, which only a
//! derivative across the quad could tell. `VICTORY_HELPER_FIRST_LANE=0` reads the first lane
//! as before; the switch is part of the shader cache's key ([`HELPER_SWITCHES`]).

use super::Lower;
use crate::emit::bitcode::{Attr, V};

/// The environment variables of this module, for the shader cache's key.
pub const HELPER_SWITCHES: [&str; 1] = ["VICTORY_HELPER_FIRST_LANE"];

/// Whether a helper lane's first-lane read takes its own value: unless
/// `VICTORY_HELPER_FIRST_LANE=0`.
fn helper_own_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_HELPER_OWN.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os(HELPER_SWITCHES[0]).is_none_or(|v| v != "0"))
}

#[cfg(test)]
thread_local! {
    /// A test's choice for [`helper_own_on`], for its thread only.
    pub(crate) static TEST_HELPER_OWN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// First-lane reads given the helper lane's own value on this thread.
    pub(crate) static HELPER_READS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

impl Lower<'_> {
    /// `first`, the result of `v_readfirstlane_b32` of `own`: in a pixel shader a helper lane
    /// takes `own` instead (see the module's documentation).
    pub(super) fn helper_reads_own(&mut self, own: V, first: V) -> V {
        if !self.s.pixel || !helper_own_on() {
            return first;
        }
        #[cfg(test)]
        HELPER_READS.set(HELPER_READS.get() + 1);
        let c = self.cur;
        // dx.op.isHelperLane (221, shader model 6.6)
        let helper = self.s.op(c, "isHelperLane.i1", Attr::ReadOnly, self.s.t.i1, 221, &[]);
        self.s.m.select(c, helper, own, first)
    }
}
