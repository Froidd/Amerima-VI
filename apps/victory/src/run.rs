use std::path::Path;

use anyhow::{Context, Result};

use crate::{Console, Unimplemented};

#[cfg(windows)]
pub fn run(
    exe: &Path,
    unimplemented: Unimplemented,
    strict: bool,
    execute: bool,
    console: Console,
) -> Result<()> {
    use std::sync::Arc;
    use victory_hle::{HleResolver, HostPolicy};
    use victory_loader::{BindReport, UnimplementedPolicy, WithTitleDlls};

    // A title that relaunched itself: the old process must be gone first.
    victory_hle::modules::lifecycle::wait_for_previous();
    let cfg = victory_core::Config::load()?;
    let original = std::fs::read(exe).with_context(|| format!("reading {}", exe.display()))?;
    let mut prepared = victory_loader::prepare(&original)?;
    let hash = prepared.original_hash.to_hex();
    let build = victory_game::identify(&hash);
    match build {
        Some(build) => println!("build          {} ({hash})", build.label),
        None => println!("build          unknown ({hash})"),
    }
    apply_title_patches(&mut prepared, build, console)?;

    let images = cfg.cache_subdir("images")?;
    victory_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    let image = victory_loader::load(&prepared, &images)?;
    // The program is mapped from the copy `load` wrote: the file's bytes
    // and their patched copy are not read again, and were held for the
    // whole run (two blocks of 114.7 MB each for the title, in
    // physical memory: run 65's memory map).
    drop(prepared);
    drop(original);
    victory_hle::runtime::set_main_image(image.base());
    victory_hle::runtime::set_image_path(image.base(), exe);
    println!(
        "mapped at      {:#x} (preferred {:#x})",
        image.base(),
        image.info().image_base
    );
    let resolver = HleResolver::new(if strict {
        HostPolicy::none()
    } else {
        HostPolicy::default()
    });
    let wanted = |dll: &str| title_dll(&resolver.host, dll);
    let title_dir = exe.parent().unwrap_or(Path::new("."));
    // A missing manifest leaves id 0 and no storage quota.
    let manifest =
        std::fs::read_to_string(title_dir.join("MicrosoftGame.config")).unwrap_or_default();
    let title = victory_hle::runtime::Title::from_manifest(&manifest);
    let storage = cfg.data_subdir(&format!("{:08X}/storage", title.id))?;
    println!(
        "title          {:08X}, storage {} ({} MB)",
        title.id,
        storage.display(),
        title.storage_bytes >> 20
    );
    // The console's fixed drives: the package as `G:`, temporary files `T:`.
    victory_hle::modules::files::mount_at('G', title_dir);
    let temp = cfg.data_subdir(&format!("{:08X}/temp", title.id))?;
    victory_hle::modules::files::mount_at('T', &temp);
    victory_hle::runtime::set_title(victory_hle::runtime::Title { storage, ..title });
    victory_hle::console::set(match console {
        Console::SeriesX => victory_hle::console::Console::SeriesX,
        Console::SeriesS => victory_hle::console::Console::SeriesS,
    });
    println!("console        {}", victory_hle::console::current().name());
    let dlls = victory_loader::load_title_dlls(image.info(), title_dir, &images, &wanted)?;
    for (name, dll) in &dlls {
        println!("title dll      {name} at {:#x}", dll.base());
        victory_hle::runtime::set_image_path(dll.base(), &title_dir.join(name));
    }

    let policy = match unimplemented {
        Unimplemented::Trap => UnimplementedPolicy::Trap,
        Unimplemented::Zero => UnimplementedPolicy::ReturnZero,
    };
    let with_dlls = WithTitleDlls {
        inner: &resolver,
        dlls: &dlls,
    };
    let show = |name: &str, report: BindReport| {
        println!(
            "bound          {name}: {} hle, {} host, {} title, {} missing",
            report.hle,
            report.host,
            report.title,
            report.missing.len()
        );
        for m in &report.missing {
            println!("  missing      {}!{}", m.dll, m.symbol);
        }
    };
    for (name, dll) in &dlls {
        show(name, dll.bind_imports(&with_dlls, policy)?);
    }
    let exe_name = exe.file_name().unwrap_or_default().to_string_lossy();
    show(&exe_name, image.bind_imports(&with_dlls, policy)?);
    if !execute {
        println!("not executing (pass --execute to start the title)");
        return Ok(());
    }
    victory_loader::report_crashes();
    victory_loader::log_crashes_to(temp.with_file_name("crashes.log"));
    victory_hle::runtime::use_console_timers();
    #[cfg(feature = "diagnostics")]
    diagnostics(&image, &cfg);
    let late = LateDlls {
        host: resolver.host.clone(),
        title_dir: title_dir.to_owned(),
        cache_dir: images,
        policy,
        mapped: std::sync::Mutex::new(dlls.clone()),
        lock: LoaderLock::default(),
    };
    victory_hle::runtime::set_title_dll_loader(Box::new(move |file| {
        late.load(file, show).map_err(|e| format!("{e:#}"))
    }));
    // SAFETY: imports are bound; from here on we run title code.
    let main = unsafe { Arc::new(image).spawn_main(dlls)? };
    let code = main
        .join()
        .map_err(|_| anyhow::anyhow!("title main thread panicked"))??;
    println!("title exited with {code}");
    Ok(())
}

/// The debugging aids (README): scheduled stack dumps, watched values and
/// memory saved on a crash.
#[cfg(all(windows, feature = "diagnostics"))]
fn diagnostics(image: &victory_loader::LoadedImage, cfg: &victory_core::Config) {
    victory_loader::dump_stacks_on_schedule();
    victory_hle::modules::audio::capture::start();
    watch(image.base(), image.info().size_of_image as usize);
    // Debugging aid: `VICTORY_CRASH_SAVE=<rva>:<len>,...` (hex) writes those
    // title ranges to `crash-<rva>.bin` in the cache dir on a crash.
    let size = image.info().size_of_image as usize;
    let ranges = std::env::var("VICTORY_CRASH_SAVE").unwrap_or_default();
    let hex = |s: &str| usize::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
    victory_loader::save_on_crash(
        ranges
            .split(',')
            .filter_map(|r| r.split_once(':'))
            .filter_map(|(rva, len)| Some((hex(rva)?, hex(len)?)))
            .filter(|&(rva, len)| rva.checked_add(len).is_some_and(|end| end <= size))
            .map(|(rva, len)| {
                let file = cfg.cache_dir.join(format!("crash-{rva:x}.bin"));
                (image.base() + rva, len, file)
            })
            .collect(),
    );
}

/// Debugging aid: `VICTORY_WATCH=<rva>,...` (hex) logs the u32 at each
/// title+rva whenever it changes, polled every 5 ms (an engine's state, say).
#[cfg(all(windows, feature = "diagnostics"))]
fn watch(base: usize, size: usize) {
    let Ok(list) = std::env::var("VICTORY_WATCH") else {
        return;
    };
    let rvas: Vec<usize> = list
        .split(',')
        .filter_map(|r| usize::from_str_radix(r.trim().trim_start_matches("0x"), 16).ok())
        .filter(|&rva| rva + 4 <= size)
        .collect();
    std::thread::spawn(move || {
        let mut seen = vec![None; rvas.len()];
        loop {
            for (&rva, seen) in rvas.iter().zip(&mut seen) {
                // SAFETY: four bytes inside the mapped image, checked above.
                let value = unsafe { ((base + rva) as *const u32).read_volatile() };
                if *seen != Some(value) {
                    eprintln!("VIctory: title+{rva:#x} = {value:#x}");
                    *seen = Some(value);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    });
}

/// DLLs the host or our runtime provide are never taken from the title.
#[cfg(windows)]
fn title_dll(host: &victory_hle::HostPolicy, dll: &str) -> bool {
    // (a DLL a module wraps is mapped too: the module forwards to it)
    !host.allows(dll)
        && (victory_hle::modules::bvh::wraps(dll) || !victory_hle::registry().iter().any(|m| m.serves(dll)))
}

/// Title DLLs the title loads itself (`LoadLibrary`) that nothing imports,
/// e.g. The title's upscaler behind its FidelityFX loader.
#[cfg(windows)]
struct LateDlls {
    host: victory_hle::HostPolicy,
    title_dir: std::path::PathBuf,
    cache_dir: std::path::PathBuf,
    policy: victory_loader::UnimplementedPolicy,
    /// Every title DLL mapped so far, to bind new ones against.
    mapped: std::sync::Mutex<Vec<(String, victory_loader::LoadedImage)>>,
    lock: LoaderLock,
}

#[cfg(windows)]
impl LateDlls {
    /// Every `LoadLibrary` of the title comes here first. Returns a title
    /// image called `file`, mapping it and the title DLLs it needs first,
    /// binding them and running their `DllMain` on the calling thread, as
    /// the Windows loader would; `None` if `file` is no title image.
    fn load(
        &self,
        file: &str,
        show: impl Fn(&str, victory_loader::BindReport),
    ) -> Result<Option<usize>> {
        use victory_hle::runtime::{forget_image, image_named, set_image_path};
        // Waits while another thread initialises a DLL; a `DllMain` that
        // loads another DLL re-enters.
        self.lock.hold(|| {
            if let Some(base) = image_named(file) {
                return Ok(Some(base));
            }
            let new = {
                let mut mapped = self.mapped.lock().unwrap_or_else(|e| e.into_inner());
                let wanted = |dll: &str| title_dll(&self.host, dll) && image_named(dll).is_none();
                let new = victory_loader::load_title_dll(
                    file,
                    &self.title_dir,
                    &self.cache_dir,
                    &wanted,
                )?;
                let hle = victory_hle::HleResolver::new(self.host.clone());
                let old = victory_loader::WithTitleDlls {
                    inner: &hle,
                    dlls: &mapped,
                };
                let resolver = victory_loader::WithTitleDlls {
                    inner: &old,
                    dlls: &new,
                };
                for (name, dll) in &new {
                    println!(
                        "title dll      {name} at {:#x} (loaded by the title)",
                        dll.base()
                    );
                    show(name, dll.bind_imports(&resolver, self.policy)?);
                    set_image_path(dll.base(), &self.title_dir.join(name));
                }
                // Visible before their `DllMain`s run, which may load more.
                mapped.extend(new.iter().cloned());
                new
            };
            let failed = new.iter().enumerate().find_map(|(i, (name, dll))| {
                // SAFETY: bound above, dependencies attached first.
                let attached = unsafe { dll.attach() };
                attached
                    .err()
                    .map(|e| (i, e.context(format!("attaching {name}"))))
            });
            let Some((i, error)) = failed else {
                return Ok(new.last().map(|(_, dll)| dll.base()));
            };
            // As `LoadLibrary` does when a `DllMain` fails: detach what this
            // load attached (the failed one too) and unmap all of it.
            let bases: Vec<_> = new.iter().map(|(_, d)| d.base()).collect();
            self.mapped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, d)| !bases.contains(&d.base()));
            for (_, done) in new[..=i].iter().rev() {
                // SAFETY: attached (or failing to) on this thread just now.
                unsafe { done.detach() };
            }
            for (_, dll) in new {
                forget_image(dll.base());
                // SAFETY: detached, and no title code holds it yet.
                unsafe { dll.unload() };
            }
            Err(error)
        })
    }
}

/// The Windows loader lock's shape: one thread at a time, re-entered by
/// the thread that holds it.
#[cfg(windows)]
#[derive(Default)]
struct LoaderLock {
    owner: std::sync::Mutex<(Option<std::thread::ThreadId>, usize)>,
    free: std::sync::Condvar,
}

#[cfg(windows)]
impl LoaderLock {
    fn hold<T>(&self, f: impl FnOnce() -> T) -> T {
        let me = std::thread::current().id();
        let lock = || self.owner.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut owner = lock();
            while owner.0.is_some_and(|o| o != me) {
                owner = self.free.wait(owner).unwrap_or_else(|e| e.into_inner());
            }
            *owner = (Some(me), owner.1 + 1);
        }
        let result = f();
        let mut owner = lock();
        owner.1 -= 1;
        if owner.1 == 0 {
            owner.0 = None;
            self.free.notify_one();
        }
        result
    }
}

/// One title-code patch for [`victory_loader::PreparedImage::patch`], with
/// the name the run logs.
#[cfg(windows)]
type TitlePatch = (String, u32, Vec<u8>, Vec<u8>);

/// Makes the known build's code patches in the prepared copy, then any
/// given by hand, and logs each. The bytes each expects must all be there
/// before any is written (a patch for another build of the title is an
/// error and changes nothing), and a patched copy has a file name of its
/// own. After fxceless/victory-fork#798 (Kyle S).
#[cfg(windows)]
fn apply_title_patches(
    prepared: &mut victory_loader::PreparedImage,
    build: Option<&victory_game::KnownBuild>,
    console: Console,
) -> Result<()> {
    let patches = title_patches(
        build,
        known_patches_on(
            console,
            std::env::var("VICTORY_TITLE_PATCHES").ok().as_deref(),
        ),
        // `VICTORY_TITLE_PATCH=<rva>:<old hex>:<new hex>,...`: more, for
        // experiments; each checked like the known ones.
        &std::env::var("VICTORY_TITLE_PATCH").unwrap_or_default(),
    )?;
    if patches.is_empty() {
        return Ok(());
    }
    let runs: Vec<_> = patches
        .iter()
        .map(|(_, rva, old, new)| (*rva, old.clone(), new.clone()))
        .collect();
    prepared
        .patch(&runs)
        .context("title patches (VICTORY_TITLE_PATCHES=0 leaves the known build's out)")?;    for (name, rva, old, new) in &patches {
        println!(
            "title patch    +{rva:#x} {name}: {} -> {}",
            hex(old),
            hex(new)
        );
    }
    Ok(())
}

/// Whether a run makes the known build's patches: on the smaller console's
/// profile only, unless `VICTORY_TITLE_PATCHES` (`switch`) says `0` (never)
/// or `1` (on either profile).
///
/// The build's patches are the upscaler choice of fork #798, made for a
/// Series S. On the default profile they were not the no-op their note
/// expected: runs `speed-main-m14` and `-m15` (2026-11-25, the first
/// default-profile runs with them) showed everything out of the sun black
/// in the shot on the balcony, and a sea of brighter cyan, where
/// `speed-main-m13` (without them) shows the house wall teal and the
/// railing lit; `bisect-1`, the same tree with them left out on the default
/// profile, shows that shot lit again (ROADMAP S-12). Why they matter there
/// is not known: the patched chooser also skips the lazy set-up it makes on
/// its first call (a value it keeps for other code), and the second patched
/// function returns a kept value behind a devirtualized call, not only the
/// choice.
#[cfg(windows)]
fn known_patches_on(console: Console, switch: Option<&str>) -> bool {
    match switch.map(str::trim) {
        Some("0") => false,
        Some("1") => true,
        _ => console == Console::SeriesS,
    }
}

/// The patches a run makes: the known build's when `known` (none for an
/// unknown build), then those of `spec`, `<rva>:<old hex>:<new hex>`
/// entries separated by commas.
#[cfg(windows)]
fn title_patches(
    build: Option<&victory_game::KnownBuild>,
    known: bool,
    spec: &str,
) -> Result<Vec<TitlePatch>> {
    let mut patches = Vec::new();
    if known {
        for p in build.map_or(&[][..], |b| b.patches) {
            patches.push((
                p.name.to_owned(),
                p.rva,
                p.expect.to_vec(),
                p.write.to_vec(),
            ));
        }
    }
    for one in spec.split(',').filter(|p| !p.trim().is_empty()) {
        let parts: Vec<&str> = one.split(':').collect();
        anyhow::ensure!(
            parts.len() == 3,
            "VICTORY_TITLE_PATCH entry is not <rva>:<old>:<new>: {one}"
        );
        let rva = parts[0].trim();
        let rva = rva
            .strip_prefix("0x")
            .or_else(|| rva.strip_prefix("0X"))
            .unwrap_or(rva);
        let rva = u32::from_str_radix(rva, 16)
            .with_context(|| format!("VICTORY_TITLE_PATCH entry's RVA: {one}"))?;
        patches.push((
            "VICTORY_TITLE_PATCH".to_owned(),
            rva,
            from_hex(parts[1])?,
            from_hex(parts[2])?,
        ));
    }
    Ok(patches)
}

/// Bytes as lower-case hex.
#[cfg(windows)]
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Bytes from hex digits.
#[cfg(windows)]
fn from_hex(s: &str) -> Result<Vec<u8>> {
    let s = s.trim();
    anyhow::ensure!(
        s.is_ascii() && s.len().is_multiple_of(2),
        "not an even number of hex digits: {s}"
    );
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).with_context(|| format!("not hex: {s}")))
        .collect()
}

#[cfg(all(test, windows))]
mod tests {
    use std::sync::{Arc, Mutex};

    #[test]
    fn the_known_patches_are_the_smaller_consoles_unless_asked_for() {
        use crate::Console::{SeriesS, SeriesX};
        assert!(!super::known_patches_on(SeriesX, None));
        assert!(super::known_patches_on(SeriesS, None));
        assert!(!super::known_patches_on(SeriesS, Some("0")));
        assert!(super::known_patches_on(SeriesX, Some("1")));
        assert!(!super::known_patches_on(SeriesX, Some("")));
    }

    #[test]
    fn title_patches_come_from_the_build_and_the_switch() {
        let build = &victory_game::KNOWN_BUILDS[0];
        let known = super::title_patches(Some(build), true, "").unwrap();
        assert_eq!(known.len(), build.patches.len());
        assert!(
            super::title_patches(Some(build), false, "")
                .unwrap()
                .is_empty()
        );
        assert!(super::title_patches(None, true, " ").unwrap().is_empty());

        let extra = super::title_patches(None, true, "0x1A2b:9090:cc90, 30:00:01").unwrap();
        assert_eq!(extra.len(), 2);
        assert_eq!(extra[0].1, 0x1a2b);
        assert_eq!(extra[0].2, [0x90, 0x90]);
        assert_eq!(extra[0].3, [0xcc, 0x90]);
        assert_eq!(extra[1].1, 0x30);
        assert_eq!(super::hex(&extra[0].3), "cc90");
        let both = super::title_patches(Some(build), true, "30:00:01").unwrap();
        assert_eq!(both.len(), build.patches.len() + 1);

        for bad in ["30:00", "zz:00:01", "30:0:01", "30:00:0g", "30:é0:01"] {
            assert!(super::title_patches(None, true, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn loader_lock_is_reentrant_and_exclusive() {
        let lock = Arc::new(super::LoaderLock::default());
        assert_eq!(lock.hold(|| lock.hold(|| 7)), 7);
        let order = Arc::new(Mutex::new(Vec::new()));
        let other = lock.hold(|| {
            let (theirs, their_order) = (lock.clone(), order.clone());
            let other = std::thread::spawn(move || {
                theirs.hold(|| their_order.lock().unwrap().push(2));
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
            order.lock().unwrap().push(1);
            other
        });
        other.join().unwrap();
        assert_eq!(*order.lock().unwrap(), [1, 2]);
    }
}

#[cfg(not(windows))]
pub fn run(_: &Path, _: Unimplemented, _: bool, _: bool, _: Console) -> Result<()> {
    anyhow::bail!("running titles requires Windows")
}
