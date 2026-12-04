//! `victory`: the command-line front end.
//!
//! Every command reads the user's own files and writes only to stdout or to
//! the user's cache directory (outside the repository).

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
mod agility;
mod census;
mod inspect;
#[cfg(windows)]
mod play;
#[cfg(all(windows, feature = "diagnostics"))]
mod replay;
mod run;
mod shader;
mod startup;
mod translate;
#[cfg(windows)]
mod warm;

use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(windows)]
use anyhow::Context;
use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "victory",
    version,
    about = "Run an Xbox Series title natively on Windows (Series S by default)"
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
        /// Worker threads (default: every logical core).
        #[arg(long)]
        jobs: Option<usize>,
        /// Warm the run's shader cache: a file of shader hashes (the 16
        /// hex digits a run's log names a shader by, anywhere in a line);
        /// the containers with those hashes are translated into the
        /// cache and nothing else is done. Set `VICTORY_HOST_WAVE` and
        /// `VICTORY_VIEW_LIMIT` to what the run's log says of the host.
        #[arg(long)]
        warm: Option<PathBuf>,
    },
    /// Translate every shader found (as `translate` finds them) into the
    /// shader cache, so that no run has to: a few minutes, once per change
    /// of the translator.
    Shaders {
        paths: Vec<PathBuf>,
        /// Worker threads (default: every logical core).
        #[arg(long)]
        jobs: Option<usize>,
    },
    /// Make the host pipelines of every pipeline the title ever created
    /// (runs with `VICTORY_PIPELINE_BOOK=1` write them down), so that the
    /// driver's cache on disk has them before a run needs one: once per change
    /// of the translator or the driver. Goes on where it was stopped.
    #[cfg(windows)]
    Warm {
        /// Processes at once (default: two thirds of the logical cores).
        #[arg(long)]
        jobs: Option<usize>,
        /// At most this many pipelines.
        #[arg(long)]
        limit: Option<usize>,
        /// Those made before too.
        #[arg(long)]
        again: bool,
        /// Only the pipelines earlier runs drew with.
        #[arg(long)]
        used: bool,
        /// (What the processes it starts are given.)
        #[arg(long, hide = true)]
        these: Option<String>,
    },
    /// Play: the title with this fork's settings, as a start with no
    /// command at all does (a double click on the program beside the
    /// title's `game_scarlett_master.exe`). F1 in the game is the settings
    /// menu, F3 the stats panel.
    #[cfg(windows)]
    Play(play::Play),
    /// Fetch NVIDIA's DLSS and frame generation files from NVIDIA's GitHub
    /// (about 70 MB) to where `play` looks for them.
    #[cfg(windows)]
    GetDlss,
    /// Prepare and bind a title; with --execute, use the same settings as play.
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
        /// Bypass the play preset and F1 settings (the old run behaviour; for comparisons).
        #[cfg(windows)]
        #[arg(long, requires = "execute")]
        engine_defaults: bool,
        #[cfg(windows)]
        #[command(flatten)]
        graphics: play::LaunchOptions,
        #[command(flatten)]
        console: ConsoleChoice,
        /// Arguments for the title, after `--` (it reads the whole command
        /// line; a title that relaunches itself passes some).
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Run a captured frame's GPU work again (diagnostics builds; see
    /// docs/replay.md).
    #[cfg(all(windows, feature = "diagnostics"))]
    Replay(replay::Replay),
    /// Show the resolved configuration and check it.
    Config,
    /// Show the loaded D3D12 runtime and Shader Model of the default adapter without a game.
    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    D3d12Check {
        /// Also load and enable the matching debug layer in this process only.
        #[arg(long)]
        debug_layer: bool,
    },
    /// Check NVIDIA Streamline, DLSS and DLSS Frame Generation on this PC
    /// without the title (`VICTORY_STREAMLINE_DIR`, `VICTORY_DLSS_MODE`,
    /// `VICTORY_DLSS_PRESET`): what loads and what this GPU supports; with
    /// --device, the host device handed over and DLSS run three times on
    /// stand-in textures; with --present too, three seconds of presents with
    /// frame generation in a window of ours.
    #[cfg(windows)]
    UpscalerCheck {
        /// The output size, `<width>x<height>`.
        #[arg(long, default_value = "2560x1440")]
        output: String,
        /// Make the host device and run DLSS on it.
        #[arg(long)]
        device: bool,
        /// Present for three seconds with frame generation (with --device).
        #[arg(long)]
        present: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
enum ConsoleModel {
    SeriesX,
    #[default]
    SeriesS,
}

impl ConsoleModel {
    fn arg(self) -> &'static str {
        match self {
            Self::SeriesX => "series-x",
            Self::SeriesS => "series-s",
        }
    }
}

impl From<ConsoleModel> for victory_hle::console::Console {
    fn from(model: ConsoleModel) -> Self {
        match model {
            ConsoleModel::SeriesX => Self::SeriesX,
            ConsoleModel::SeriesS => Self::SeriesS,
        }
    }
}

#[derive(clap::Args, Clone, Debug)]
struct ConsoleChoice {
    /// Console profile (default: series-s, unless a normal launch has a saved F1 choice).
    #[arg(long, value_enum, value_name = "MODEL")]
    console: Option<ConsoleModel>,
    /// Use Series S (same as --console series-s).
    #[arg(long, conflicts_with = "console")]
    series_s: bool,
}

impl ConsoleChoice {
    fn selected(&self) -> Option<ConsoleModel> {
        if self.series_s { Some(ConsoleModel::SeriesS) } else { self.console }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Unimplemented {
    Trap,
    Zero,
}

fn main() -> Result<ExitCode> {
    // The handoff must precede play::prepare, which clears inherited
    // launch switches and opens the settings and log files.
    #[cfg(windows)]
    victory_hle::modules::lifecycle::wait_for_previous()
        .context("无法等待上一个 VIctory 进程退出")?;

    // The audio recorder `run` starts for `VICTORY_AUDIO_CAPTURE`.
    #[cfg(all(windows, feature = "diagnostics"))]
    if std::env::var_os("VICTORY_AUDIO_CAPTURE").is_some() {
        victory_core::logging::init("info");
        if victory_hle::modules::audio::capture::child() {
            return Ok(ExitCode::SUCCESS);
        }
    }
    // Started with nothing after its name (a double click): play.
    let mut args: Vec<_> = std::env::args_os().collect();
    let bare = args.len() == 1;
    if bare && cfg!(windows) {
        args.push("play".into());
    }
    let cli = Cli::try_parse_from(&args).unwrap_or_else(|err| {
        startup::exit_cli(err, args.get(1).and_then(|s| s.to_str()))
    });
    let failure = match &cli.command {
        #[cfg(windows)]
        Command::Play(_) => Some("游戏启动失败"),
        Command::Run { execute: true, .. } => Some("游戏启动失败"),
        Command::Run { execute: false, .. } => Some("游戏加载检查失败"),
        _ => None,
    };
    match (dispatch(cli), failure) {
        (Err(err), Some(label)) => {
            // Preserve the entire cause chain (paths, OS errors and HRESULTs).
            eprintln!("{label}：{err:#}");
            #[cfg(windows)]
            if bare {
                play::hold_window();
            }
            Ok(ExitCode::FAILURE)
        }
        (result, _) => result.map(|()| ExitCode::SUCCESS),
    }
}

fn dispatch(cli: Cli) -> Result<()> {
    // Normal launches apply the same settings and name their log before
    // logging starts. Bind-only and the explicit diagnostic bypass do not.
    #[cfg(windows)]
    if let Command::Play(options) = &cli.command {
        let (exe, console) = play::prepare(options.exe.as_deref(), &options.graphics, options.console.selected(), true)?;
        victory_core::logging::init("info");
        return run::run(&exe, Unimplemented::Trap, false, true, console);
    }
    #[cfg(windows)]
    let prepared = match &cli.command {
        Command::Run { exe, execute, engine_defaults, graphics, unimplemented, strict, title_args, console } => {
            if *execute && !engine_defaults {
                let restart = !strict && matches!(unimplemented, Unimplemented::Trap) && title_args.is_empty();
                Some(play::prepare(Some(exe), graphics, console.selected(), restart)?)
            } else {
                anyhow::ensure!(
                    *graphics == play::LaunchOptions::default(),
                    "--set 和图形选项只能用于 play 或 run --execute，不能与 --engine-defaults 同时使用。"
                );
                None
            }
        }
        _ => None,
    };
    victory_core::logging::init("info");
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
            warm,
        } => {
            // `VICTORY_VIEW_LIMIT=<null slot>`: translate as on a host whose view heap is capped
            if let Some(n) = std::env::var("VICTORY_VIEW_LIMIT").ok().and_then(|v| v.parse().ok()) {
                victory_shader::emit::set_view_heap_limit(n);
            }
            // `VICTORY_HOST_WAVE=32`: translate as for a GPU whose waves are at most 32 lanes
            if let Some(n) = std::env::var("VICTORY_HOST_WAVE").ok().and_then(|v| v.parse().ok()) {
                victory_shader::emit::set_host_max_wave(n);
            }
            if let Some(file) = warm {
                return translate::warm(paths, &file, jobs);
            }
            translate::run(paths, validate, pipelines, list, jobs)
        }
        Command::Shaders { paths, jobs } => translate::precompile(paths, jobs),
        #[cfg(windows)]
        Command::Warm { jobs, limit, again, used, these } => warm::run(jobs, limit, again, used, these),
        #[cfg(windows)]
        Command::Play(_) => unreachable!("handled above"),
        #[cfg(windows)]
        Command::GetDlss => play::get_dlss(),
        Command::Run {
            exe,
            unimplemented,
            strict,
            execute,
            title_args,
            console,
            ..
        } => {
            victory_hle::runtime::set_title_args(title_args);
            let requested = console.selected().unwrap_or_default();
            #[cfg(windows)]
            let (exe, requested) = prepared.unwrap_or((exe, requested));
            run::run(&exe, unimplemented, strict, execute, requested)
        }
        #[cfg(all(windows, feature = "diagnostics"))]
        Command::Replay(options) => replay::run(options),
        Command::Config => show_config(),
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        Command::D3d12Check { debug_layer } => agility::check(debug_layer),
        #[cfg(windows)]
        Command::UpscalerCheck { output, device, present } => {
            let size = output
                .split_once(['x', 'X'])
                .and_then(|(w, h)| Some([w.trim().parse().ok()?, h.trim().parse().ok()?]))
                .ok_or_else(|| anyhow::anyhow!("--output {output}: not <width>x<height>"))?;
            for line in victory_hle::streamline::check(size, device || present, present) {
                println!("{line}");
            }
            Ok(())
        }
    }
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
