//! NVIDIA DLSS Super Resolution through NVIDIA Streamline, loaded at run time
//! from a folder of the user's (`VICTORY_DLSS=1`; DLSS stage D2).
//!
//! Ported, trimmed to the upscaling alone (no frame generation, no Reflex,
//! no FSR 3), from trustno1-coder/VIctory-NVIDIA
//! (`crates/victory-gpu/src/streamline.rs`, GPL-3.0), whose Streamline ABI
//! (`abi.rs`) and plan (`plan.rs`: modes, states, camera constants) are
//! taken unchanged; the FidelityFX description layouts behind it are
//! DexNom's (DexNom/VIctory, GPL-3.0-or-later). Here it is called from
//! [`crate::upscale`], which serves the title's FidelityFX DLL
//! (`VICTORY_FFX=1`): DLSS records the upscaling at that place of the
//! title's list, from the same colour, depth and motion vectors into the
//! same output, in place of the D1 stand-in scale.
//!
//! - `VICTORY_DLSS=1`: on (needs `VICTORY_FFX=1`).
//! - `VICTORY_STREAMLINE_DIR`: the folder of `sl.interposer.dll`,
//!   `sl.common.dll`, `sl.dlss.dll` and `nvngx_dlss.dll` (Streamline SDK
//!   2.14.16, `bin\x64`; default [`DEFAULT_DIR`]).
//! - `VICTORY_DLSS_PRESET` (default, j, k, l, m), `VICTORY_DLSS_JITTER` and
//!   `VICTORY_DLSS_MV` (`x,y` multipliers, `1,1` by default),
//!   `VICTORY_STREAMLINE_LOG=<folder>` (Streamline's own log, verbose).
//!
//! Streamline is used with manual hooking: nothing of D3D12 or DXGI is
//! hooked; the host device is handed over with `slSetD3DDevice`. Anything
//! missing (the folder, a signature, the feature on this GPU) leaves the D1
//! scale, with a warning in the log.

use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

pub(crate) mod abi;
#[allow(dead_code)]
pub(crate) mod plan;

/// Where `sl.interposer.dll` and the rest are by default.
pub const DEFAULT_DIR: &str = r"C:\dev\sdk\streamline-sdk-v2.14.16\bin\x64";
const INTERPOSER: &str = "sl.interposer.dll";
// trustno1's project id and engine name, as Streamline wants some.
const PROJECT_ID: &CStr = c"6f0d7b2e-3a41-4c1e-9b57-2d8e4f1a9c30";
const ENGINE_VERSION: &CStr = c"VIctory 0.1";
const VIEWPORT_DLSS: u32 = 1;

/// What the user asked for, read from the environment once.
#[derive(Clone, Debug)]
struct Asked {
    preset: u32,
    dir: PathBuf,
    jitter: [f32; 2],
    mvec: [f32; 2],
    log_dir: Option<PathBuf>,
    /// `VICTORY_FRAMEGEN=1`: DLSS Frame Generation on our present ([`present_begins`]).
    framegen: bool,
}

fn asked() -> Option<Asked> {
    let var = |name: &str| std::env::var(name).ok();
    if var("VICTORY_DLSS").is_none_or(|v| v.trim() != "1") {
        return None;
    }
    let preset = match var("VICTORY_DLSS_PRESET") {
        Some(name) => plan::preset(&name).unwrap_or_else(|| {
            tracing::warn!("VICTORY_DLSS_PRESET={name}: not one of default, j, k, l, m; default taken");
            0
        }),
        None => 0,
    };
    Some(Asked {
        preset,
        dir: var("VICTORY_STREAMLINE_DIR").map_or_else(|| PathBuf::from(DEFAULT_DIR), PathBuf::from),
        jitter: plan::pair(var("VICTORY_DLSS_JITTER").as_deref()),
        mvec: plan::pair(var("VICTORY_DLSS_MV").as_deref()),
        log_dir: var("VICTORY_STREAMLINE_LOG").filter(|v| !v.trim().is_empty() && v.trim() != "0").map(PathBuf::from),
        framegen: var("VICTORY_FRAMEGEN").is_some_and(|v| v.trim() == "1"),
    })
}

struct Library(windows_sys::Win32::Foundation::HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: this owns the reference LoadLibraryExW took.
        unsafe { windows_sys::Win32::Foundation::FreeLibrary(self.0) };
    }
}

// SAFETY: a module handle.
unsafe impl Send for Library {}
// SAFETY: as above.
unsafe impl Sync for Library {}

/// The library's exported functions this file calls.
struct Sl {
    _library: Library,
    init: abi::SlInit,
    is_feature_supported: abi::SlIsFeatureSupported,
    evaluate_feature: abi::SlEvaluateFeature,
    get_feature_requirements: abi::SlGetFeatureRequirements,
    get_feature_version: abi::SlGetFeatureVersion,
    set_constants: abi::SlSetConstants,
    get_feature_function: abi::SlGetFeatureFunction,
    get_new_frame_token: abi::SlGetNewFrameToken,
    set_d3d_device: abi::SlSetD3DDevice,
    upgrade_interface: abi::SlUpgradeInterface,
    get_native_interface: abi::SlGetNativeInterface,
    set_tag_for_frame: abi::SlSetTagForFrame,
}

static SL: OnceLock<Sl> = OnceLock::new();
static ASKED: OnceLock<Asked> = OnceLock::new();

/// The DLSS functions, once the device is set.
struct Functions {
    optimal: abi::SlDlssGetOptimalSettings,
    set_options: abi::SlDlssSetOptions,
}

static FUNCTIONS: OnceLock<Functions> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);
static NEXT_FRAME: AtomicU64 = AtomicU64::new(0);

/// What the upscaling keeps between frames, one caller at a time (the
/// library's calls are not thread safe).
#[derive(Default)]
struct Calls {
    /// Optimal render sizes by output size and mode.
    optimal: Vec<([u32; 2], u32, Option<[u32; 2]>)>,
    /// The mode and sizes the last options named.
    last: Option<(u32, [u32; 2], [u32; 2])>,
}

static CALLS: Mutex<Option<Calls>> = Mutex::new(None);

/// Loads Streamline before the host device is made (`crate::host`), if
/// `VICTORY_DLSS=1`. Says why not otherwise.
pub(crate) fn init() {
    let Some(asked) = asked() else { return };
    if !crate::upscale::on() {
        tracing::warn!("VICTORY_DLSS=1 needs VICTORY_FFX=1 (the title's FidelityFX path, which DLSS takes): DLSS stays off");
        return;
    }
    match load_and_init(&asked) {
        Ok(()) => {
            let _ = ASKED.set(asked);
        }
        Err(why) => tracing::warn!(
            folder = %asked.dir.display(),
            "Streamline: {why}; DLSS stays off (the stand-in scale runs). The folder needs sl.interposer.dll, sl.common.dll, sl.dlss.dll and nvngx_dlss.dll (Streamline SDK 2.14.16, bin\\x64)"
        ),
    }
}

fn load_and_init(asked: &Asked) -> Result<(), String> {
    let path = std::path::absolute(asked.dir.join(INTERPOSER)).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err(format!("no {INTERPOSER} in that folder (VICTORY_STREAMLINE_DIR)"));
    }
    for needed in ["sl.common.dll", "sl.dlss.dll", "nvngx_dlss.dll"] {
        if !asked.dir.join(needed).is_file() {
            return Err(format!("no {needed} in that folder"));
        }
    }
    verify_signature(&path)?;
    let sl = load(&path)?;
    let sl = SL.get_or_init(|| sl);
    let dir_wide: Vec<u16> = wide(&asked.dir);
    let paths = [dir_wide.as_ptr()];
    let log_wide = asked.log_dir.as_deref().map(wide);
    // Frame generation presents from the line's thread, in order with the
    // submissions, and needs its plugins in the folder.
    let line = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
    let mut framegen = asked.framegen;
    if framegen && !(line("VICTORY_THIN") || line("VICTORY_ASYNC_SUBMIT")) {
        tracing::warn!("VICTORY_FRAMEGEN=1 needs the line of submissions (VICTORY_THIN=1 or VICTORY_ASYNC_SUBMIT=1): frame generation stays off");
        framegen = false;
    }
    if framegen {
        for needed in ["sl.dlss_g.dll", "sl.reflex.dll", "sl.pcl.dll", "nvngx_dlssg.dll"] {
            if !asked.dir.join(needed).is_file() {
                tracing::warn!("VICTORY_FRAMEGEN=1: no {needed} in the Streamline folder: frame generation stays off");
                framegen = false;
            }
        }
    }
    let mut features = vec![abi::FEATURE_DLSS];
    if framegen {
        features.extend([abi::FEATURE_DLSS_G, abi::FEATURE_REFLEX, abi::FEATURE_PCL]);
    }
    let preferences = abi::Preferences {
        base: abi::BaseStructure::new(abi::PREFERENCES, 1),
        show_console: false,
        log_level: if asked.log_dir.is_some() { abi::LOG_VERBOSE } else { abi::LOG_DEFAULT },
        paths_to_plugins: paths.as_ptr(),
        num_paths_to_plugins: 1,
        path_to_logs_and_data: log_wide.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
        allocate_callback: std::ptr::null(),
        release_callback: std::ptr::null(),
        log_message_callback: Some(log_message),
        // No downloads (OTA): only what is in the folder runs.
        flags: abi::DISABLE_CL_STATE_TRACKING
            | abi::DISABLE_DEBUG_TEXT
            | abi::USE_MANUAL_HOOKING
            | (if framegen { abi::USE_DXGI_FACTORY_PROXY } else { 0 })
            | abi::USE_FRAME_BASED_RESOURCE_TAGGING,
        features_to_load: features.as_ptr(),
        num_features_to_load: features.len() as u32,
        application_id: 0,
        engine: abi::ENGINE_CUSTOM,
        engine_version: ENGINE_VERSION.as_ptr(),
        project_id: PROJECT_ID.as_ptr(),
        render_api: abi::RENDER_API_D3D12,
    };
    // SAFETY: a filled preferences structure; the library copies what it keeps.
    let code = unsafe { (sl.init)(&preferences, abi::SDK_VERSION) };
    if code != 0 {
        return Err(format!("slInit failed: {} ({code})", abi::result_name(code)));
    }
    let adapter = default_adapter();
    let supported = match adapter.as_ref() {
        None => Err("no adapter".to_owned()),
        Some((_, luid)) => {
            let info = abi::AdapterInfo {
                base: abi::BaseStructure::new(abi::ADAPTER_INFO, 1),
                device_luid: std::ptr::from_ref(luid).cast(),
                device_luid_size: size_of_val(luid) as u32,
                vk_physical_device: std::ptr::null_mut(),
            };
            // SAFETY: an adapter description that lives through the call.
            let code = unsafe { (sl.is_feature_supported)(abi::FEATURE_DLSS, &info) };
            if code == 0 { Ok(()) } else { Err(format!("{} ({code})", abi::result_name(code))) }
        }
    };
    if !report(supported, sl) {
        return Err("DLSS Super Resolution is not supported on this GPU or driver".into());
    }
    if framegen {
        let feature_supported = |feature: u32| -> Result<(), String> {
            let Some((_, luid)) = adapter.as_ref() else { return Err("no adapter".into()) };
            let info = abi::AdapterInfo {
                base: abi::BaseStructure::new(abi::ADAPTER_INFO, 1),
                device_luid: std::ptr::from_ref(luid).cast(),
                device_luid_size: size_of_val(luid) as u32,
                vk_physical_device: std::ptr::null_mut(),
            };
            // SAFETY: an adapter description that lives through the call.
            let code = unsafe { (sl.is_feature_supported)(feature, &info) };
            if code == 0 { Ok(()) } else { Err(format!("{} ({code})", abi::result_name(code))) }
        };
        for (feature, name) in [(abi::FEATURE_DLSS_G, "DLSS Frame Generation"), (abi::FEATURE_REFLEX, "Reflex")] {
            if let Err(why) = feature_supported(feature) {
                tracing::warn!("Streamline: {name} is not supported here: {why}; frame generation stays off");
                framegen = false;
            }
        }
        if framegen {
            tracing::warn!("Streamline: DLSS Frame Generation and Reflex are supported on this GPU");
        }
    }
    FG_PLANNED.store(framegen, Release);
    tracing::warn!(
        library = %path.display(),
        adapter = adapter.as_ref().map_or("?", |a| a.0.as_str()),
        preset = asked.preset,
        "Streamline loaded (manual hooking, no downloads): DLSS Super Resolution"
    );
    Ok(())
}

/// Logs whether DLSS is supported, with its requirements; whether it is.
fn report(supported: Result<(), String>, sl: &Sl) -> bool {
    // SAFETY: plain data; pointers null, counts zero.
    let mut requirements: abi::FeatureRequirements = unsafe { std::mem::zeroed() };
    requirements.base = abi::BaseStructure::new(abi::FEATURE_REQUIREMENTS, 2);
    // SAFETY: a structure to fill.
    let asked = unsafe { (sl.get_feature_requirements)(abi::FEATURE_DLSS, &mut requirements) };
    let needs = (asked == 0).then(|| {
        format!(
            "OS {} (needs {}), driver {} (needs {})",
            requirements.os_version_detected,
            requirements.os_version_required,
            requirements.driver_version_detected,
            requirements.driver_version_required,
        )
    });
    match supported {
        Ok(()) => {
            tracing::warn!(requirements = needs.as_deref().unwrap_or("?"), "Streamline: DLSS Super Resolution is supported on this GPU");
            true
        }
        Err(why) => {
            tracing::warn!(requirements = needs.as_deref().unwrap_or("?"), "Streamline: DLSS Super Resolution is not supported here: {why}");
            false
        }
    }
}

unsafe extern "C" fn log_message(kind: u32, message: *const c_char) {
    if message.is_null() {
        return;
    }
    // SAFETY: a NUL-terminated message for the call.
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    let text = text.trim_end();
    // (Every plugin in the folder that was not asked for says so.)
    let noise = text.contains("since it is was not requested by the host");
    match kind {
        abi::LOG_ERROR => tracing::error!(target: "streamline", "{text}"),
        abi::LOG_WARN if !noise => tracing::warn!(target: "streamline", "{text}"),
        _ => tracing::debug!(target: "streamline", "{text}"),
    }
}

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// The first adapter (where a device made with no adapter named is, as
/// `crate::host` makes it): its name and LUID.
fn default_adapter() -> Option<(String, windows::Win32::Foundation::LUID)> {
    // SAFETY: plain DXGI queries.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let adapter = factory.EnumAdapters1(0).ok()?;
        let desc = adapter.GetDesc1().ok()?;
        let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        Some((String::from_utf16_lossy(&desc.Description[..len]), desc.AdapterLuid))
    }
}

/// The Authenticode signature of `path` (NVIDIA signs its DLLs), checked
/// without going online.
fn verify_signature(path: &Path) -> Result<(), String> {
    use windows_sys::Win32::Security::WinTrust::*;
    let file = wide(path);
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: file.as_ptr(),
        hFile: std::ptr::null_mut(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: filled structures that live through both calls.
    let code = unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: as above; closes the state the first call opened.
    unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
    if code == 0 {
        Ok(())
    } else {
        Err(format!("{} is not validly signed ({:#x})", path.display(), code as u32))
    }
}

fn load(path: &Path) -> Result<Sl, String> {
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    let file = wide(path);
    // Its own folder and System32 only, never the current folder.
    // SAFETY: a NUL-terminated full path.
    let module =
        unsafe { LoadLibraryExW(file.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if module.is_null() {
        return Err(format!("{INTERPOSER} did not load ({})", std::io::Error::last_os_error()));
    }
    let library = Library(module);
    let find = |name: &CStr| {
        // SAFETY: a loaded module and a NUL-terminated name.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }
            .map(|f| f as *const c_void)
            .ok_or_else(|| format!("{INTERPOSER} has no {}", name.to_string_lossy()))
    };
    macro_rules! get {
        ($name:literal, $t:ty) => {
            // SAFETY: the export of that name has the header's signature.
            unsafe { std::mem::transmute::<*const c_void, $t>(find($name)?) }
        };
    }
    Ok(Sl {
        init: get!(c"slInit", abi::SlInit),
        is_feature_supported: get!(c"slIsFeatureSupported", abi::SlIsFeatureSupported),
        evaluate_feature: get!(c"slEvaluateFeature", abi::SlEvaluateFeature),
        get_feature_requirements: get!(c"slGetFeatureRequirements", abi::SlGetFeatureRequirements),
        get_feature_version: get!(c"slGetFeatureVersion", abi::SlGetFeatureVersion),
        set_constants: get!(c"slSetConstants", abi::SlSetConstants),
        get_feature_function: get!(c"slGetFeatureFunction", abi::SlGetFeatureFunction),
        get_new_frame_token: get!(c"slGetNewFrameToken", abi::SlGetNewFrameToken),
        set_d3d_device: get!(c"slSetD3DDevice", abi::SlSetD3DDevice),
        upgrade_interface: get!(c"slUpgradeInterface", abi::SlUpgradeInterface),
        get_native_interface: get!(c"slGetNativeInterface", abi::SlGetNativeInterface),
        set_tag_for_frame: get!(c"slSetTagForFrame", abi::SlSetTagForFrame),
        _library: library,
    })
}

/// The host device is made (`crate::host`): Streamline is given it and the
/// DLSS functions are fetched. With frame generation planned, also its
/// functions, Reflex on, and the direct queue made through Streamline's
/// device proxy: the native queue behind it is returned, for the host to
/// use as its own ([`proxied_queue`]).
pub(crate) fn device_made(device: &ID3D12Device) -> Option<ID3D12CommandQueue> {
    let (Some(sl), Some(_)) = (SL.get(), ASKED.get()) else { return None };
    // SAFETY: the native device.
    let code = unsafe { (sl.set_d3d_device)(device.as_raw()) };
    if code != 0 {
        tracing::warn!("Streamline: slSetD3DDevice failed: {} ({code}); DLSS stays off", abi::result_name(code));
        return None;
    }
    let function = |name: &CStr| -> Option<*mut c_void> {
        let mut f = std::ptr::null_mut();
        // SAFETY: a NUL-terminated name and an out pointer.
        let code = unsafe { (sl.get_feature_function)(abi::FEATURE_DLSS, name.as_ptr(), &mut f) };
        if code != 0 || f.is_null() {
            tracing::warn!("Streamline: no {} ({}, {code})", name.to_string_lossy(), abi::result_name(code));
            return None;
        }
        Some(f)
    };
    let (Some(optimal), Some(set_options)) = (function(c"slDLSSGetOptimalSettings"), function(c"slDLSSSetOptions")) else {
        tracing::warn!("Streamline: DLSS stays off (its functions are missing)");
        return None;
    };
    // SAFETY: the functions of those names have the header's signatures.
    let functions = unsafe {
        Functions {
            optimal: std::mem::transmute::<*mut c_void, abi::SlDlssGetOptimalSettings>(optimal),
            set_options: std::mem::transmute::<*mut c_void, abi::SlDlssSetOptions>(set_options),
        }
    };
    let mut version = abi::FeatureVersion {
        base: abi::BaseStructure::new(abi::FEATURE_VERSION, 1),
        version_sl: abi::Version::default(),
        version_ngx: abi::Version::default(),
    };
    // SAFETY: a structure to fill.
    if unsafe { (sl.get_feature_version)(abi::FEATURE_DLSS, &mut version) } == 0 {
        tracing::warn!(streamline = %version.version_sl, ngx = %version.version_ngx, "Streamline: DLSS Super Resolution ready");
    }
    let _ = FUNCTIONS.set(functions);
    READY.store(true, Release);
    if FG_PLANNED.load(Acquire) {
        return framegen_made(sl, device);
    }
    None
}

/// Whether DLSS takes the title's upscalings.
pub(crate) fn ready() -> bool {
    READY.load(Acquire)
}

/// The host textures DLSS is given and the states they are in: colour,
/// depth, motion vectors, output.
pub(crate) struct Textures {
    pub(crate) colour: (ID3D12Resource, u32),
    pub(crate) depth: (ID3D12Resource, u32),
    pub(crate) motion: (ID3D12Resource, u32),
    pub(crate) output: (ID3D12Resource, u32),
}

/// The DLSS evaluation recorded into the open command list `list`: the
/// mode whose render size holds the title's, the options, the frame's
/// constants, the textures as local tags. The textures are left in the
/// states given (Streamline moves them to what it needs and back).
pub(crate) fn evaluate(
    list: &ID3D12GraphicsCommandList,
    textures: &Textures,
    camera: &plan::Camera,
    pre_exposure: f32,
) -> Result<(), String> {
    let (Some(sl), Some(asked), Some(functions)) = (SL.get(), ASKED.get(), FUNCTIONS.get()) else {
        return Err("Streamline is not ready".into());
    };
    let mut guard = CALLS.lock().unwrap_or_else(|e| e.into_inner());
    let calls = guard.get_or_insert_with(Calls::default);
    let output = camera.output;
    let mut optimal = |mode: u32| -> Option<[u32; 2]> {
        if let Some(&(_, _, size)) = calls.optimal.iter().find(|(o, m, _)| *o == output && *m == mode) {
            return size;
        }
        let options = abi::DlssOptions::new(mode, output, asked.preset);
        let mut settings = abi::DlssOptimalSettings::default();
        // SAFETY: filled options and a structure to fill.
        let code = unsafe { (functions.optimal)(&options, &mut settings) };
        let size = (code == 0 && settings.optimal_render_width > 0)
            .then_some([settings.optimal_render_width, settings.optimal_render_height]);
        calls.optimal.push((output, mode, size));
        size
    };
    let sizes: Vec<(u32, Option<[u32; 2]>)> = plan::MODES.iter().map(|&m| (m, optimal(m))).collect();
    let mode = plan::pick_mode(camera.render, output, |m| sizes.iter().find(|s| s.0 == m).and_then(|s| s.1))
        .ok_or_else(|| format!("no DLSS mode takes a {:?} render for a {output:?} output", camera.render))?;
    let mut options = abi::DlssOptions::new(mode, output, asked.preset);
    options.pre_exposure = if pre_exposure > 0.0 { pre_exposure } else { 1.0 };
    options.color_buffers_hdr = abi::boolean(camera.flags & plan::FFX_HIGH_DYNAMIC_RANGE != 0);
    // The title passes no exposure texture (its context asks for auto exposure).
    options.use_auto_exposure = abi::TRUE;
    let viewport = abi::ViewportHandle::new(VIEWPORT_DLSS);
    // SAFETY: filled options for our viewport.
    let code = unsafe { (functions.set_options)(&viewport, &options) };
    if code != 0 {
        return Err(format!("slDLSSSetOptions: {} ({code})", abi::result_name(code)));
    }
    let changed = calls.last != Some((mode, camera.render, output));
    calls.last = Some((mode, camera.render, output));
    let index = NEXT_FRAME.fetch_add(1, Relaxed) as u32;
    let mut token: *mut abi::FrameToken = std::ptr::null_mut();
    // SAFETY: an out pointer and an index.
    let code = unsafe { (sl.get_new_frame_token)(&mut token, &index) };
    if code != 0 || token.is_null() {
        return Err(format!("slGetNewFrameToken: {} ({code})", abi::result_name(code)));
    }
    let constants = camera.planes_in_order().constants(asked.jitter, asked.mvec);
    // SAFETY: constants for this frame and viewport.
    let code = unsafe { (sl.set_constants)(&constants, token, &viewport) };
    if code != 0 {
        return Err(format!("slSetConstants: {} ({code})", abi::result_name(code)));
    }
    let mut resources = [
        (abi::Resource::texture(textures.colour.0.as_raw(), textures.colour.1), abi::BUFFER_SCALING_INPUT_COLOR, camera.render),
        (abi::Resource::texture(textures.depth.0.as_raw(), textures.depth.1), abi::BUFFER_DEPTH, camera.render),
        (abi::Resource::texture(textures.motion.0.as_raw(), textures.motion.1), abi::BUFFER_MOTION_VECTORS, camera.motion_size()),
        (abi::Resource::texture(textures.output.0.as_raw(), textures.output.1), abi::BUFFER_SCALING_OUTPUT_COLOR, output),
    ];
    let mut tags: Vec<abi::ResourceTag> = resources
        .iter_mut()
        .map(|(r, kind, size)| abi::ResourceTag::new(r, *kind, abi::VALID_UNTIL_EVALUATE, abi::Extent::sized(*size)))
        .collect();
    let mut inputs: Vec<*const abi::BaseStructure> = vec![std::ptr::from_ref(&viewport.base)];
    inputs.extend(tags.iter_mut().map(|t| std::ptr::from_ref(&t.base)));
    // SAFETY: an open command list; inputs that live through the call.
    let code = unsafe { (sl.evaluate_feature)(abi::FEATURE_DLSS, token, inputs.as_ptr(), inputs.len() as u32, list.as_raw()) };
    if code != 0 {
        return Err(format!("slEvaluateFeature: {} ({code})", abi::result_name(code)));
    }
    if changed {
        tracing::warn!(
            render = ?camera.render,
            output = ?output,
            mode = plan::sl_mode_name(mode),
            optimal = ?sizes.iter().find(|s| s.0 == mode).and_then(|s| s.1),
            hdr = camera.flags & plan::FFX_HIGH_DYNAMIC_RANGE != 0,
            depth_inverted = camera.depth_inverted(),
            jitter = ?constants.jitter_offset,
            mvec_scale = ?constants.mvec_scale,
            near = constants.camera_near,
            far = constants.camera_far,
            "DLSS: upscaling recorded in place of the title's FidelityFX"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// DLSS Frame Generation (`VICTORY_FRAMEGEN=1`), after Draesia/victory-drae's
// port of trustno1-coder/VIctory-NVIDIA (`streamline.rs`, GPL-3.0): the
// device's direct queue and the swap chain are made through Streamline's
// proxies; every present tags the depth and motion vectors of the last DLSS
// upscaling submitted before it, with that frame's camera constants, and
// sends the latency markers frame generation needs (Reflex on). No
// interface-free colour is tagged: the interface is generated with the rest
// of the picture (it may smear while it moves).
// ---------------------------------------------------------------------------

const VIEWPORT_FG: u32 = 0;

/// Frame generation was asked for, the line of submissions is on, and its
/// plugins and this GPU support it ([`load_and_init`]).
static FG_PLANNED: AtomicBool = AtomicBool::new(false);
/// Its functions are fetched and the queue was made through the proxy.
static FG_READY: AtomicBool = AtomicBool::new(false);
/// Our swap chain is Streamline's proxy ([`swap_chain_made`]).
static SWAP_CHAIN_PROXIED: AtomicBool = AtomicBool::new(false);

struct FgFunctions {
    set_options: abi::SlDlssgSetOptions,
    get_state: abi::SlDlssgGetState,
    marker: abi::SlPclSetMarker,
}

static FG_FUNCTIONS: OnceLock<FgFunctions> = OnceLock::new();

/// Diagnostics: Reflex's options, for frame generation switched in turns
/// (`VICTORY_AB=<seconds>,VICTORY_FRAMEGEN`).
#[cfg(feature = "diagnostics")]
static REFLEX: OnceLock<abi::SlReflexSetOptions> = OnceLock::new();

/// Streamline's proxies kept for frame generation: the device that made the
/// direct queue, and the queue the swap chain is made on.
struct Proxies {
    _device: ID3D12Device,
    queue: ID3D12CommandQueue,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Proxies {}
// SAFETY: as above.
unsafe impl Sync for Proxies {}

static PROXIES: OnceLock<Proxies> = OnceLock::new();

fn framegen_made(sl: &Sl, device: &ID3D12Device) -> Option<ID3D12CommandQueue> {
    let function = |feature: u32, name: &CStr| -> Option<*mut c_void> {
        let mut f = std::ptr::null_mut();
        // SAFETY: a NUL-terminated name and an out pointer.
        let code = unsafe { (sl.get_feature_function)(feature, name.as_ptr(), &mut f) };
        if code != 0 || f.is_null() {
            tracing::warn!("Streamline: no {} ({}, {code})", name.to_string_lossy(), abi::result_name(code));
            return None;
        }
        Some(f)
    };
    let (Some(set_options), Some(get_state), Some(reflex), Some(marker)) = (
        function(abi::FEATURE_DLSS_G, c"slDLSSGSetOptions"),
        function(abi::FEATURE_DLSS_G, c"slDLSSGGetState"),
        function(abi::FEATURE_REFLEX, c"slReflexSetOptions"),
        function(abi::FEATURE_PCL, c"slPCLSetMarker"),
    ) else {
        tracing::warn!("DLSS Frame Generation stays off: its functions are missing");
        return None;
    };
    // SAFETY: the functions of those names have the header's signatures.
    let (functions, reflex) = unsafe {
        (
            FgFunctions {
                set_options: std::mem::transmute::<*mut c_void, abi::SlDlssgSetOptions>(set_options),
                get_state: std::mem::transmute::<*mut c_void, abi::SlDlssgGetState>(get_state),
                marker: std::mem::transmute::<*mut c_void, abi::SlPclSetMarker>(marker),
            },
            std::mem::transmute::<*mut c_void, abi::SlReflexSetOptions>(reflex),
        )
    };
    let options = abi::ReflexOptions {
        base: abi::BaseStructure::new(abi::REFLEX_OPTIONS, 1),
        mode: abi::REFLEX_LOW_LATENCY,
        frame_limit_us: 0,
        use_markers_to_optimize: false,
        virtual_key: 0,
        id_thread: 0,
    };
    // SAFETY: filled options.
    let code = unsafe { reflex(&options) };
    #[cfg(feature = "diagnostics")]
    let _ = REFLEX.set(reflex);
    tracing::warn!(code, result = abi::result_name(code), "Streamline: Reflex low latency on (frame generation needs it)");
    let queue = proxied_queue(sl, device)?;
    let _ = FG_FUNCTIONS.set(functions);
    FG_READY.store(true, Release);
    Some(queue)
}

/// The direct queue, made through Streamline's proxy of `device` (frame
/// generation hooks queue creation); the native queue is returned for our
/// use and the proxy kept for the swap chain.
fn proxied_queue(sl: &Sl, device: &ID3D12Device) -> Option<ID3D12CommandQueue> {
    // `slUpgradeInterface` replaces the pointer it is given with a proxy
    // holding its own reference to the device: give it one of ours.
    let ours = device.clone();
    let mut raw = ours.into_raw();
    // SAFETY: an owned reference; on success `raw` is a new proxy.
    let code = unsafe { (sl.upgrade_interface)(&mut raw) };
    if code != 0 || raw.is_null() || raw == device.as_raw() {
        if !raw.is_null() {
            // SAFETY: the reference given above, not taken over.
            drop(unsafe { ID3D12Device::from_raw(raw) });
        }
        tracing::warn!("Streamline: the device was not upgraded: {} ({code}); frame generation stays off", abi::result_name(code));
        return None;
    }
    // SAFETY: the proxy's reference, now ours.
    let proxy_device = unsafe { ID3D12Device::from_raw(raw) };
    let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() };
    // SAFETY: plain queue creation through the proxy.
    let proxy_queue: ID3D12CommandQueue = match unsafe { proxy_device.CreateCommandQueue(&desc) } {
        Ok(q) => q,
        Err(e) => {
            tracing::warn!(error = %e, "Streamline: no queue from the device proxy; frame generation stays off");
            return None;
        }
    };
    let mut native = std::ptr::null_mut();
    // SAFETY: a proxy queue; the native one comes back with a reference.
    let code = unsafe { (sl.get_native_interface)(proxy_queue.as_raw(), &mut native) };
    if code != 0 || native.is_null() {
        tracing::warn!("Streamline: no native queue behind the proxy: {} ({code}); frame generation stays off", abi::result_name(code));
        return None;
    }
    // SAFETY: the reference slGetNativeInterface added.
    let native = unsafe { ID3D12CommandQueue::from_raw(native) };
    tracing::warn!("Streamline: the direct queue was made through the device proxy (frame generation)");
    let _ = PROXIES.set(Proxies { _device: proxy_device, queue: proxy_queue });
    Some(native)
}

/// For frame generation: Streamline's proxy of `factory` and the queue
/// proxy to make the swap chain with; `None` to make it as before.
pub(crate) fn swap_chain_factory(factory: &IDXGIFactory2) -> Option<(IDXGIFactory2, ID3D12CommandQueue)> {
    if !FG_READY.load(Acquire) {
        return None;
    }
    let sl = SL.get()?;
    let queue = PROXIES.get()?.queue.clone();
    let mut raw = factory.clone().into_raw();
    // SAFETY: as for the device: an owned reference, replaced by a proxy.
    let code = unsafe { (sl.upgrade_interface)(&mut raw) };
    if code != 0 || raw.is_null() || raw == factory.as_raw() {
        if !raw.is_null() {
            // SAFETY: the reference given above, not taken over.
            drop(unsafe { IDXGIFactory2::from_raw(raw) });
        }
        tracing::warn!("Streamline: the DXGI factory was not upgraded: {} ({code}); frame generation stays off", abi::result_name(code));
        FG_READY.store(false, Release);
        return None;
    }
    // SAFETY: the proxy's reference, now ours.
    Some((unsafe { IDXGIFactory2::from_raw(raw) }, queue))
}

/// The swap chain was made through the proxy (or not, after all: then
/// frame generation stays off).
pub(crate) fn swap_chain_made(proxied: bool, error: Option<&windows::core::Error>) {
    SWAP_CHAIN_PROXIED.store(proxied, Release);
    if proxied {
        tracing::warn!("Streamline: our swap chain is Streamline's proxy; DLSS Frame Generation runs on its presents");
    } else {
        FG_READY.store(false, Release);
        tracing::warn!(
            error = error.map(|e| e.to_string()).unwrap_or_default(),
            "Streamline: the swap chain could not be made through the proxy; made as before, frame generation off"
        );
    }
}

/// The inputs of a DLSS upscaling, for the present after it.
struct Noted {
    id: u64,
    depth: std::sync::Arc<crate::resource::HostTexture>,
    motion: std::sync::Arc<crate::resource::HostTexture>,
    camera: plan::Camera,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Noted {}

static PENDING: Mutex<Vec<Noted>> = Mutex::new(Vec::new());
/// The latest upscaling submitted.
static SUBMITTED: Mutex<Option<Noted>> = Mutex::new(None);
/// The one the last present tagged.
static PRESENTED_ID: AtomicU64 = AtomicU64::new(0);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A DLSS upscaling was recorded into `list` from title textures `depth`
/// and `motion` (`crate::upscale`): noted for the present after the list is
/// submitted ([`submitted`]).
pub(crate) fn note(list: &crate::host::HostList, depth: crate::object::This, motion: crate::object::This, camera: &plan::Camera) {
    if !FG_READY.load(Acquire) {
        return;
    }
    let (Some(depth), Some(motion)) = (crate::resource::host_copy(depth), crate::resource::host_copy(motion)) else {
        return;
    };
    let id = NEXT_ID.fetch_add(1, Relaxed);
    let mut pending = lock(&PENDING);
    pending.retain(|n| id.saturating_sub(n.id) < 16);
    pending.push(Noted { id, depth, motion, camera: *camera });
    drop(pending);
    list.mark_upscale(id);
}

/// A host list that recorded upscaling `id` is submitted (in submission
/// order, before the present that follows it).
pub(crate) fn submitted(id: u64) {
    let noted = {
        let mut pending = lock(&PENDING);
        pending.iter().position(|n| n.id == id).map(|i| pending.swap_remove(i))
    };
    if let Some(noted) = noted {
        let mut latest = lock(&SUBMITTED);
        if latest.as_ref().is_none_or(|l| l.id < noted.id) {
            *latest = Some(noted);
        }
    }
}

/// What [`present_begins`] began, for [`present_ends`].
pub(crate) struct Presenting {
    token: *mut abi::FrameToken,
    frame: u32,
}

/// Frame generation state kept between presents.
struct FgCalls {
    on: bool,
    /// Presents in a row with no upscaling submitted since the one before.
    missed: u32,
    simulating: Option<u32>,
    first_tagged: bool,
    status: u32,
}

static FG_CALLS: Mutex<FgCalls> = Mutex::new(FgCalls { on: false, missed: 0, simulating: None, first_tagged: false, status: 0 });

// Since the last frame line: presents with frame generation on, frames it
// said it showed, presents with it off.
static FG_ON: AtomicU64 = AtomicU64::new(0);
static FG_SHOWN: AtomicU64 = AtomicU64::new(0);
static FG_OFF: AtomicU64 = AtomicU64::new(0);

fn frame_token(sl: &Sl, index: u32) -> Option<*mut abi::FrameToken> {
    let mut token = std::ptr::null_mut();
    // SAFETY: an out pointer and an index.
    let code = unsafe { (sl.get_new_frame_token)(&mut token, &index) };
    (code == 0 && !token.is_null()).then_some(token)
}

/// Frames shown for each one rendered: `VICTORY_FRAMEGEN_X` (2 unless set;
/// an RTX 40 generates one frame between two, so 2 is its most).
fn framegen_times() -> u32 {
    static TIMES: OnceLock<u32> = OnceLock::new();
    *TIMES.get_or_init(|| std::env::var("VICTORY_FRAMEGEN_X").ok().and_then(|v| v.trim().parse::<u32>().ok()).map_or(2, |n| n.clamp(2, 6)))
}

/// Before our swap chain's Present of title frame `frame` (back buffer
/// `size`): with frame generation, the frame's latency markers, constants
/// and tags, and frame generation on when an upscaling was submitted since
/// the last present.
pub(crate) fn present_begins(frame: u64, size: [u32; 2]) -> Option<Presenting> {
    if !FG_READY.load(Acquire) || !SWAP_CHAIN_PROXIED.load(Acquire) {
        return None;
    }
    // The tagged textures' states are those the submissions before this
    // present left: only the line of submissions orders the two.
    if !crate::queue::line_on() {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!("DLSS Frame Generation: the line of submissions did not start; frame generation stays off");
        }
        return None;
    }
    let (sl, functions, asked) = (SL.get()?, FG_FUNCTIONS.get()?, ASKED.get()?);
    // Our own count of presents: the title presents twice in some of its
    // frames (run LWQHUH, 2026-11-28), and two presents of one frame number
    // shared a frame token ("duplicated constants").
    let _ = frame;
    // (Apart from the DLSS evaluations' own frame numbers, which count from 0.)
    static PRESENTS: AtomicU64 = AtomicU64::new(1 << 30);
    let frame = PRESENTS.fetch_add(1, Relaxed) as u32;
    let token = frame_token(sl, frame)?;
    // SAFETY: markers for a token of ours.
    let mark = |m: u32| unsafe { (functions.marker)(m, token) };
    let mut calls = lock(&FG_CALLS);
    if calls.simulating != Some(frame) {
        mark(abi::SIMULATION_START);
    }
    calls.simulating = None;
    mark(abi::SIMULATION_END);
    mark(abi::RENDER_SUBMIT_START);
    mark(abi::RENDER_SUBMIT_END);
    // The latest upscaling submitted, if it is new since the last present;
    // else, while frame generation is on and for no more than [`MISSES`]
    // presents in a row, the last one again: switching frame generation off
    // and on at every such present (1,001 times in run LWQHUH) made it start
    // over each time.
    const MISSES: u32 = 30;
    let fresh = {
        let latest = lock(&SUBMITTED);
        let new = latest.as_ref().is_some_and(|n| n.id > PRESENTED_ID.load(Relaxed));
        if new {
            calls.missed = 0;
        } else {
            calls.missed = calls.missed.saturating_add(1);
        }
        latest
            .as_ref()
            .filter(|_| new || (calls.on && calls.missed <= MISSES))
            .map(|n| (n.id, n.depth.clone(), n.motion.clone(), n.camera))
    };
    let viewport = abi::ViewportHandle::new(VIEWPORT_FG);
    let tagged = if let Some((id, depth, motion, camera)) = fresh {
        PRESENTED_ID.store(id, Relaxed);
        let camera = camera.planes_in_order();
        let constants = camera.constants(asked.jitter, asked.mvec);
        // SAFETY: constants for this frame and viewport.
        let code = unsafe { (sl.set_constants)(&constants, token, &viewport) };
        let mut resources = [
            (abi::Resource::texture(depth.texture.as_raw(), depth.state.load(Relaxed)), abi::BUFFER_DEPTH, camera.render),
            (abi::Resource::texture(motion.texture.as_raw(), motion.state.load(Relaxed)), abi::BUFFER_MOTION_VECTORS, camera.motion_size()),
        ];
        let tags: Vec<abi::ResourceTag> = resources
            .iter_mut()
            .map(|(r, kind, size)| abi::ResourceTag::new(r, *kind, abi::VALID_UNTIL_PRESENT, abi::Extent::sized(*size)))
            .collect();
        // SAFETY: tags of live textures in the states they are in at the
        // present (the line of submissions sends the present after them).
        let tag_code = unsafe { (sl.set_tag_for_frame)(token, &viewport, tags.as_ptr(), tags.len() as u32, std::ptr::null_mut()) };
        if !calls.first_tagged || code != 0 || tag_code != 0 {
            calls.first_tagged = true;
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Relaxed) < 4 {
                tracing::warn!(
                    constants = abi::result_name(code),
                    tags = abi::result_name(tag_code),
                    render = ?camera.render,
                    output = ?camera.output,
                    back_buffer = ?size,
                    depth_state = format_args!("{:#x}", resources[0].0.state),
                    motion_state = format_args!("{:#x}", resources[1].0.state),
                    "DLSS Frame Generation: depth and motion vectors tagged for the present"
                );
            }
        }
        code == 0 && tag_code == 0
    } else {
        if calls.on {
            // No upscaling this frame (a menu, a load): what was tagged may
            // no longer hold what it did.
            let tags = [abi::BUFFER_DEPTH, abi::BUFFER_MOTION_VECTORS]
                .map(|kind| abi::ResourceTag::new(std::ptr::null_mut(), kind, abi::VALID_UNTIL_PRESENT, abi::Extent::default()));
            // SAFETY: null tags.
            unsafe { (sl.set_tag_for_frame)(token, &viewport, tags.as_ptr(), tags.len() as u32, std::ptr::null_mut()) };
        }
        false
    };
    // Diagnostics: frame generation, and Reflex's low latency with it (the
    // launcher's off has neither), on and off in turns while the title runs
    // (`VICTORY_AB=<seconds>,VICTORY_FRAMEGEN`, `crate::ab`).
    #[cfg(feature = "diagnostics")]
    let tagged = match crate::ab::pick("VICTORY_FRAMEGEN") {
        Some(on) => {
            if on != calls.on && (tagged || calls.on) {
                if let Some(reflex) = REFLEX.get() {
                    let options = abi::ReflexOptions {
                        base: abi::BaseStructure::new(abi::REFLEX_OPTIONS, 1),
                        mode: if on { abi::REFLEX_LOW_LATENCY } else { abi::REFLEX_OFF },
                        frame_limit_us: 0,
                        use_markers_to_optimize: false,
                        virtual_key: 0,
                        id_thread: 0,
                    };
                    // SAFETY: filled options.
                    unsafe { (*reflex)(&options) };
                }
            }
            tagged && on
        }
        None => tagged,
    };
    if tagged != calls.on {
        let mut options = abi::DlssgOptions::new(if tagged { abi::DLSSG_ON } else { abi::DLSSG_OFF });
        let mut generated = framegen_times() - 1;
        if tagged && generated > 1 {
            let mut state = abi::DlssgState::default();
            // SAFETY: a structure to fill, no options.
            let code = unsafe { (functions.get_state)(&viewport, &mut state, std::ptr::null()) };
            let most = if code == 0 { state.num_frames_to_generate_max.max(1) } else { 1 };
            if generated > most {
                tracing::warn!(asked = generated + 1, given = most + 1, "DLSS Frame Generation: more frames asked than this card generates");
                generated = most;
            }
        }
        options.num_frames_to_generate = generated;
        options.flags = abi::DLSSG_RETAIN_RESOURCES_WHEN_OFF;
        options.num_back_buffers = 2;
        options.color_width = size[0];
        options.color_height = size[1];
        options.on_error_callback = Some(present_error);
        // SAFETY: filled options for viewport 0, on the presenting thread.
        let code = unsafe { (functions.set_options)(&viewport, &options) };
        tracing::warn!(frame, on = tagged, times = generated + 1, code, result = abi::result_name(code), "DLSS Frame Generation switched");
        // 39, "out of VRAM": set all the same, with the card past its budget.
        if code == 0 || code == 39 {
            calls.on = tagged;
        }
    }
    if calls.on {
        FG_ON.fetch_add(1, Relaxed);
    } else {
        FG_OFF.fetch_add(1, Relaxed);
    }
    drop(calls);
    mark(abi::PRESENT_START);
    Some(Presenting { token, frame })
}

unsafe extern "C" fn present_error(error: *const i32) {
    // SAFETY: the error for the call.
    let code = unsafe { error.as_ref() }.copied().unwrap_or(0);
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Relaxed) < 4 {
        tracing::warn!(hresult = format_args!("{:#x}", code as u32), "DLSS Frame Generation: a present failed");
    }
}

/// After our swap chain's Present: the frame's last marker, the next
/// frame's first, and what frame generation reports.
pub(crate) fn present_ends(presenting: Option<Presenting>) {
    let Some(Presenting { token, frame }) = presenting else { return };
    let (Some(sl), Some(functions)) = (SL.get(), FG_FUNCTIONS.get()) else { return };
    // SAFETY: a marker for this frame's token.
    unsafe { (functions.marker)(abi::PRESENT_END, token) };
    let mut calls = lock(&FG_CALLS);
    if let Some(next) = frame_token(sl, frame.wrapping_add(1)) {
        // SAFETY: as above, for the next frame.
        unsafe { (functions.marker)(abi::SIMULATION_START, next) };
        calls.simulating = Some(frame.wrapping_add(1));
    }
    // (For the window's caption: frames on screen for this present.)
    let mut shown = 1;
    if calls.on {
        let mut state = abi::DlssgState::default();
        let viewport = abi::ViewportHandle::new(VIEWPORT_FG);
        // SAFETY: a structure to fill, no options.
        let code = unsafe { (functions.get_state)(&viewport, &mut state, std::ptr::null()) };
        if code == 0 {
            shown = state.num_frames_actually_presented.max(1);
            FG_SHOWN.fetch_add(u64::from(state.num_frames_actually_presented), Relaxed);
            if state.status != calls.status {
                calls.status = state.status;
                tracing::warn!(
                    status = format_args!("{:#x}", state.status),
                    "DLSS Frame Generation status changed (0 ok, 1 output too small, 2 Reflex not seen, 4 HDR format, 8 constants invalid, 16 back buffer index not asked)"
                );
            }
        }
    }
    CAPTION_SHOWN.fetch_add(u64::from(shown), Relaxed);
}

/// Frames on screen since the last [`caption_shown`], frame generation's
/// included (`crate::host`'s window caption).
static CAPTION_SHOWN: AtomicU64 = AtomicU64::new(0);

/// For the window's caption: frames on screen since the last call, frame
/// generation's included; `None` without frame generation (then they are the
/// frames presented).
pub(crate) fn caption_shown() -> Option<u64> {
    FG_READY.load(Acquire).then(|| CAPTION_SHOWN.swap(0, Relaxed))
}

/// Our swap chain's buffers are about to be made again: frame generation is
/// off until the next present with an upscaling (Streamline asks so).
pub(crate) fn resizing() {
    if !FG_READY.load(Acquire) || !SWAP_CHAIN_PROXIED.load(Acquire) {
        return;
    }
    let Some(functions) = FG_FUNCTIONS.get() else { return };
    let mut calls = lock(&FG_CALLS);
    if calls.on {
        let options = abi::DlssgOptions::new(abi::DLSSG_OFF);
        let viewport = abi::ViewportHandle::new(VIEWPORT_FG);
        // SAFETY: filled options.
        unsafe { (functions.set_options)(&viewport, &options) };
        calls.on = false;
    }
}

/// For the frame lines: presents with frame generation on and off, and the
/// frames it showed, per frame.
pub(crate) fn line(frames: f64) {
    if !FG_READY.load(Acquire) {
        return;
    }
    let [on, shown, off] = [&FG_ON, &FG_SHOWN, &FG_OFF].map(|c| c.swap(0, Relaxed) as f64 / frames.max(1.0));
    tracing::info!(
        "DLSS Frame Generation per frame: {on:.2} presents with it on, {off:.2} off; {shown:.2} frames shown ({:.2} for each rendered)",
        if on > 0.0 { shown / on } else { 0.0 }
    );
}
