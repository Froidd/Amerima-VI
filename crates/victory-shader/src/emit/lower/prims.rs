//! A mesh program's primitive export (`exp prim`): each corner is a 9-bit vertex index in a
//! 10-bit field at bits 0, 10 and 20, with its edge flag above it (bits 9, 19 and 29), which
//! only the console's edge-flag rasterisation reads; bit 31 culls the primitive. Masked to ten
//! bits, a corner with its flag set named vertex 512 or more, past every mesh program's
//! vertices, and the primitive was culled as one naming a vertex no lane writes: the title's
//! edge-flagged triangles were not drawn. Upstream VIctory pull request #1718
//! (tjthebigbearcat-hub), with its draw test. `VICTORY_PRIM_INDEX_BITS=10` masks ten bits as
//! before; the switch is part of the shader cache's key ([`PRIM_SWITCHES`]).

/// The environment variables of this module, for the shader cache's key.
pub const PRIM_SWITCHES: [&str; 1] = ["VICTORY_PRIM_INDEX_BITS"];

/// The mask of a corner's vertex index in its field: nine bits, unless
/// `VICTORY_PRIM_INDEX_BITS=10`.
pub(super) fn index_mask() -> u32 {
    static TEN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *TEN.get_or_init(|| std::env::var_os(PRIM_SWITCHES[0]).is_some_and(|v| v == "10")) {
        0x3FF
    } else {
        0x1FF
    }
}
