//! Pixel programs the console depth-tests before they run.
//!
//! A pixel program's `DB_SHADER_CONTROL` (in its native record) says whether the console runs
//! the depth and stencil tests before the shader: bit 12, `DEPTH_BEFORE_SHADER`, which the
//! console compiler sets for HLSL `[earlydepthstencil]`. The host is told the same
//! (ShaderFlags `ForceEarlyDepthStencil`). Without it the host tests after the shader, and a
//! program that writes unordered views writes them for pixels the depth test then rejects:
//! the title's glass prepass wrote its depth and motion for every pixel of a window pane,
//! a character standing in front of it too, and a later pass copied those over the
//! character's. After fxceless/victory-fork#907 (SpaghettiMaster545).
//!
//! `VICTORY_EARLY_DEPTH=0`: not declared, as before (part of the shader cache's key).

use crate::emit::container::SigElement;
use crate::native::StageIo;

/// Whether a pixel program with `io` and `outputs` is declared to test depth and stencil
/// before it runs: the console's bit, and no export of depth, stencil or coverage (bits 0-2
/// and 8 of `DB_SHADER_CONTROL`, or such an output), which cannot be tested before it runs.
pub(crate) fn early_depth(io: &StageIo, outputs: &[SigElement]) -> bool {
    const DEPTH_BEFORE_SHADER: u32 = 1 << 12;
    const EXPORTS: u32 = 0b111 | 1 << 8;
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let StageIo::Ps { db_shader_control, .. } = io else {
        return false;
    };
    *ON.get_or_init(|| std::env::var_os("VICTORY_EARLY_DEPTH").is_none_or(|v| v != "0"))
        && db_shader_control & DEPTH_BEFORE_SHADER != 0
        && db_shader_control & EXPORTS == 0
        // SV_Depth, SV_DepthLessEqual, SV_DepthGreaterEqual, SV_Coverage, SV_StencilRef.
        && !outputs.iter().any(|o| matches!(o.kind, 14 | 17 | 18 | 19 | 20))
}
