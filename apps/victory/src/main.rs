//! `victory`: the command-line front end.
//!
//! Every command reads the user's own files and writes only to stdout or to
//! the user's cache directory (outside the repository).

mod census;
mod inspect;
mod run;
mod shader;
mod translate;

use std::num::NonZeroUsize;
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "victory",
    version,
    about = "Run an Xbox Series title natively on Windows"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Summarise one PE image: headers, sections, imports, TLS, build id.
    Inspect {
        file: PathBuf,
        /// List every imported function.
        #[arg(long)]
        imports: bool,
        /// List every exported function.
        #[arg(long)]
        exports: bool,
    },
    /// Aggregate the imports of every PE image under the given paths and
    /// show which ones our runtime covers. Defaults to the configured
    /// game and test-title directories.
    Census {
        paths: Vec<PathBuf>,
        /// Do not count host pass-through as covered.
        #[arg(long)]
        strict: bool,
        /// List every missing `dll!function`, most used first.
        #[arg(long)]
        missing: bool,
    },
    /// List the `dll!export` pairs an import library describes.
    LibExports {
        lib: PathBuf,
        /// List every export, not just per-DLL counts.
        #[arg(long)]
        list: bool,
    },
    /// Find shader containers in files or directories (also inside engine
    /// archives, if uncompressed) and report their layout.
    ShaderInfo {
        paths: Vec<PathBuf>,
        /// Print one line per container found.
        #[arg(long)]
        verbose: bool,
        /// Also list the decoded native instructions (implies --verbose).
        #[arg(long)]
        disasm: bool,
    },
    /// Run every shader found (containers, SGD5 files) through the
    /// translator and report what it cannot handle yet.
    Translate {
        paths: Vec<PathBuf>,
        /// Check emitted DXIL with dxil.dll's validator (`VICTORY_DXIL`,
        /// else the newest Windows SDK's).
        #[arg(long)]
        validate: bool,
        /// Also create a host D3D12 pipeline for each emitted shader.
        #[arg(long)]
        pipelines: bool,
        /// Print one line per program and outcome.
        #[arg(long)]
        list: bool,
        /// Worker threads, at least 1 (default: every logical core).
        #[arg(long)]
        jobs: Option<NonZeroUsize>,
    },
    /// Prepare, map and bind a title executable; with --execute, run it.
    Run {
        exe: PathBuf,
        /// What unimplemented imports do when called.
        #[arg(long, value_enum, default_value_t = Unimplemented::Trap)]
        unimplemented: Unimplemented,
        /// Disable host pass-through (everything must be implemented by us).
        #[arg(long)]
        strict: bool,
        /// Actually start the title. Without it, stop after binding.
        #[arg(long)]
        execute: bool,
        /// The console model the title sees (device type, memory). Without
        /// it, `VICTORY_CONSOLE` (`series-x` or `series-s`), else series-x.
        #[arg(long, value_enum)]
        console: Option<Console>,
        /// Arguments for the title, after `--` (it reads the whole command
        /// line; a title that relaunches itself passes some).
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Translate the shaders earlier runs asked for into the shader cache,
    /// so the next run finds them there instead of translating while the
    /// title waits. Use the same build and translation settings as the runs
    /// (`VICTORY_SHADER_LOOP_LIMIT`): they are part of the cache key.
    Precompile {
        /// Worker threads (default: every logical core but two).
        #[arg(long)]
        jobs: Option<usize>,
    },
    /// Show the resolved configuration and check it.
    Config,
}

#[derive(Clone, Copy, ValueEnum)]
enum Unimplemented {
    Trap,
    Zero,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Console {
    SeriesX,
    SeriesS,
}

/// The console for a run without `--console`: `VICTORY_CONSOLE`
/// (`series-x` or `series-s`, as the option takes), so the run script's
/// command line need not change to pick the profile; Series X when unset or
/// empty. Anything else is an error, not a silent Series X.
fn console_from_env(value: Option<&str>) -> Result<Console> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(Console::SeriesX),
        Some(v) => Console::from_str(v, true)
            .map_err(|_| anyhow::anyhow!("VICTORY_CONSOLE={v}: expected series-x or series-s")),
    }
}

fn main() -> Result<()> {
    victory_core::logging::init("info");
    // The audio recorder `run` starts for `VICTORY_AUDIO_CAPTURE`.
    #[cfg(all(windows, feature = "diagnostics"))]
    if victory_hle::modules::audio::capture::child() {
        return Ok(());
    }
    let cli = Cli::parse();
    match cli.command {
        Command::Inspect {
            file,
            imports,
            exports,
        } => inspect::run(&file, imports, exports),
        Command::Census {
            paths,
            strict,
            missing,
        } => census::run(paths, strict, missing),
        Command::LibExports { lib, list } => inspect::lib_exports(&lib, list),
        Command::ShaderInfo {
            paths,
            verbose,
            disasm,
        } => shader::run(paths, verbose || disasm, disasm),
        Command::Translate {
            paths,
            validate,
            pipelines,
            list,
            jobs,
        } => {
            // `VICTORY_VIEW_LIMIT=<null slot>`: translate as on a host whose view heap is capped
            if let Some(n) = std::env::var("VICTORY_VIEW_LIMIT").ok().and_then(|v| v.parse().ok()) {
                victory_shader::emit::set_view_heap_limit(n);
            }
            // `VICTORY_HOST_WAVE=32`: translate as for a GPU whose waves are at most 32 lanes
            if let Some(n) = std::env::var("VICTORY_HOST_WAVE").ok().and_then(|v| v.parse().ok()) {
                victory_shader::emit::set_host_max_wave(n);
            }
            translate::run(paths, validate, pipelines, list, jobs.map(NonZeroUsize::get))
        }
        Command::Run {
            exe,
            unimplemented,
            strict,
            execute,
            console,
            title_args: _,
        } => {
            let console = match console {
                Some(c) => c,
                None => console_from_env(std::env::var("VICTORY_CONSOLE").ok().as_deref())?,
            };
            run::run(&exe, unimplemented, strict, execute, console)
        }
        Command::Precompile { jobs } => precompile(jobs),
        Command::Config => show_config(),
    }
}

fn precompile(jobs: Option<usize>) -> Result<()> {
    let cfg = victory_core::Config::load()?;
    victory_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    let jobs = jobs.unwrap_or_else(|| {
        std::thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(2).max(1))
    });
    let started = std::time::Instant::now();
    let Some((cached, translated, refused)) =
        victory_hle::modules::d3d12x::precompile_shaders(jobs)
    else {
        anyhow::bail!("no shader cache or no host D3D12 device");
    };
    println!(
        "shaders: {cached} already in the cache, {translated} translated now, {refused} known refusals ({jobs} threads, {:.0} s)",
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

fn show_config() -> Result<()> {
    let cfg = victory_core::Config::load()?;
    let status = |p: &Option<PathBuf>| match p {
        Some(p) if p.exists() => format!("{}", p.display()),
        Some(p) => format!("{}  (does not exist)", p.display()),
        None => "(not set)".to_owned(),
    };
    println!(
        "config file : {}",
        cfg.source
            .as_ref()
            .map_or("(none)".into(), |p| p.display().to_string())
    );
    println!("game_dir    : {}", status(&cfg.game_dir));
    println!("cache_dir   : {}", cfg.cache_dir.display());
    println!("data_dir    : {}", cfg.data_dir.display());
    for t in &cfg.test_titles {
        println!("test_title  : {}", status(&Some(t.clone())));
    }
    for p in cfg
        .game_dir
        .iter()
        .chain(&cfg.test_titles)
        .chain([&cfg.cache_dir, &cfg.data_dir])
    {
        if let Err(e) = victory_core::ensure_outside_repo(p) {
            println!("POLICY VIOLATION: {e}");
        }
    }
    Ok(())
}

/// Paths given on the command line, or the configured game + test titles.
pub(crate) fn default_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if !paths.is_empty() {
        return Ok(paths);
    }
    let cfg = victory_core::Config::load()?;
    let all: Vec<PathBuf> = cfg.game_dir.into_iter().chain(cfg.test_titles).collect();
    anyhow::ensure!(
        !all.is_empty(),
        "no paths given and none configured (see victory.example.toml)"
    );
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jobs(args: &[&str]) -> Result<Option<usize>, clap::Error> {
        let all = [&["victory", "translate", "shaders"][..], args].concat();
        match Cli::try_parse_from(all)?.command {
            Command::Translate { jobs, .. } => Ok(jobs.map(NonZeroUsize::get)),
            _ => unreachable!(),
        }
    }

    #[test]
    fn translate_jobs_must_be_at_least_one() {
        let zero = jobs(&["--jobs", "0"]).expect_err("--jobs 0 is refused");
        assert_eq!(zero.kind(), clap::error::ErrorKind::ValueValidation);
        assert_eq!(jobs(&["--jobs", "1"]).unwrap(), Some(1));
        assert_eq!(jobs(&[]).unwrap(), None);
    }

    #[test]
    fn console_comes_from_the_option_then_the_environment() {
        let console = |args: &[&str]| {
            let all = [&["victory", "run", "title.exe"][..], args].concat();
            match Cli::try_parse_from(all).unwrap().command {
                Command::Run { console, .. } => console,
                _ => unreachable!(),
            }
        };
        assert_eq!(console(&[]), None);
        assert_eq!(console(&["--console", "series-s"]), Some(Console::SeriesS));
        assert_eq!(console_from_env(None).unwrap(), Console::SeriesX);
        assert_eq!(console_from_env(Some(" ")).unwrap(), Console::SeriesX);
        let s = console_from_env(Some("series-s")).unwrap();
        assert_eq!(s, Console::SeriesS);
        let x = console_from_env(Some("Series-X")).unwrap();
        assert_eq!(x, Console::SeriesX);
        assert!(console_from_env(Some("series_s")).is_err());
        assert!(console_from_env(Some("one")).is_err());
    }
}
