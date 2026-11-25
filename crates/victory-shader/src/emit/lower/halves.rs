//! 16-bit typed buffer accesses (`buffer_load_format_d16_*`, `buffer_store_format_d16_*`)
//! that move each channel's 16 bits as they are.
//!
//! The title moves the tensors of the network that animates faces (`compute_graph_ops:*`,
//! about 2,650 dispatches a frame in the opening cutscene) with these instructions, through
//! views of `R16G16B16A16_UINT` and `R16_UINT`: half floats and plain 16-bit integers side by
//! side. On the console each channel's 16 bits go as they are. They were lowered as floats
//! (`bufferLoad.f32` then `legacyF32ToF16`, `legacyF16ToF32` then `bufferStore.f32`): a float
//! access through an integer view, which D3D12 does not define, and on an RTX 5080 every load
//! gave 0, so the network computed zeros and no mouth moved. Through a view whose descriptor
//! the program loads from a fixed place of a descriptor table (all 231 of the title's such
//! accesses) they now go as unsigned integers (`bufferLoad.i32` / `bufferStore.i32`, the
//! handle annotated as four `u32`), packed and unpacked into halves as before. After
//! fxceless/victory-fork#927 (tippythetaidum: measured on an RTX 5080, the network's arena and
//! output went from all zeros to changing, and the faces animate).
//!
//! shortcut: the view there must be a 16-bit unsigned (or otherwise exactly carried)
//! integer format, as the title's are; #927 also has the host show the shader a 16-bit
//! float or signed view at such a place as its unsigned twin, which is not carried. A d16
//! access through a view reached any other way keeps the float path.
//!
//! Off by default since 2026-11-25, `VICTORY_D16_UINT=1` turns it on (part of the shader
//! cache's key): with it on, the main character's arms came out dark reddish-brown with a
//! lighter band in the open world (run `speed-main-b3`, the user's screenshot), and with it
//! off in the same build they are skin again (run `bisect-d16`). The rule moves bits exactly
//! (the card test), so the likely reading is that what the network now computes reaches
//! something after it that we get wrong, or that the rule covers accesses it should not;
//! not found yet. Until then the faces do not animate.

use super::Lower;
use crate::native::RootType;
use crate::resource::Source;

/// Whether d16 accesses through a table's view go as integers: with `VICTORY_D16_UINT=1`
/// (and in this crate's tests, which check the rule itself).
fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match std::env::var_os("VICTORY_D16_UINT") {
        Some(v) => v != "0",
        None => cfg!(test),
    })
}

impl Lower<'_> {
    /// The table descriptor `src` is, as (root parameter, dword in the table), when the code
    /// loads it from a fixed place in a table: the load's own place. `None` for a descriptor
    /// picked at run time, built in the code or chosen by control flow.
    fn table_place(&self, src: &Source) -> Option<(u8, u32)> {
        let Source::Loaded { load, first } = src else {
            return None;
        };
        let a = self.scalar.get(load)?;
        let rp = self.x.native.layout.get(a.param)?;
        (rp.root == RootType::Table && a.dynamic.is_none()).then(|| (rp.slot, a.offset / 4 + u32::from(*first)))
    }

    /// Whether a d16 typed buffer access through `src` moves its channels' 16 bits as
    /// unsigned integers (a view loaded from a fixed place of a table).
    pub(super) fn halves_as_integers(&self, src: &Source) -> bool {
        on() && self.table_place(src).is_some()
    }
}
