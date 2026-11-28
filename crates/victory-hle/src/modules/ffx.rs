//! `amd_fidelityfx_loader_xbox.dll` and `amd_fidelityfx_upscaler_xbox.dll`:
//! the FidelityFX API, served by `victory_gpu::upscale` (`VICTORY_FFX=1`,
//! DLSS stage D1). Registered only with the switch: without it the title's
//! own DLLs stay what a `LoadLibrary` finds.
use victory_gpu::upscale;

use crate::{HleExport, HleModule};

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "fidelityfx",
        dlls: &["amd_fidelityfx_loader_xbox.dll", "amd_fidelityfx_upscaler_xbox.dll"],
        exports: vec![
            HleExport { name: "ffxCreateContext", address: upscale::create_context as *const () as usize },
            HleExport { name: "ffxDestroyContext", address: upscale::destroy_context as *const () as usize },
            HleExport { name: "ffxConfigure", address: upscale::configure as *const () as usize },
            HleExport { name: "ffxQuery", address: upscale::query as *const () as usize },
            HleExport { name: "ffxDispatch", address: upscale::dispatch as *const () as usize },
        ],
    }
}
