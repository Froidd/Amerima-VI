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
    let features = [abi::FEATURE_DLSS];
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
        _library: library,
    })
}

/// The host device is made (`crate::host`): Streamline is given it and the
/// DLSS functions are fetched.
pub(crate) fn device_made(device: &ID3D12Device) {
    let (Some(sl), Some(_)) = (SL.get(), ASKED.get()) else { return };
    // SAFETY: the native device.
    let code = unsafe { (sl.set_d3d_device)(device.as_raw()) };
    if code != 0 {
        tracing::warn!("Streamline: slSetD3DDevice failed: {} ({code}); DLSS stays off", abi::result_name(code));
        return;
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
        return;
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
