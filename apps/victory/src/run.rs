use std::path::Path;

use anyhow::{Context, Result};

use crate::{ConsoleModel, Unimplemented};

#[cfg_attr(not(any(test, windows)), allow(dead_code))]
#[path = "native_1440p.rs"]
mod native_1440p;

#[cfg(any(windows, test))]
const SKIP_CPU_CHECK_ENV: &str = "VICTORY_SKIP_CPU_CHECK";

#[cfg(any(windows, test))]
fn skip_cpu_check(value: Option<&str>) -> bool {
    value == Some("1")
}

#[cfg(any(windows, test))]
fn check_cpu_features_with(has_avx2: bool, skip_env: Option<&str>) -> Result<()> {
    if has_avx2 || skip_cpu_check(skip_env) {
        return Ok(());
    }
    anyhow::bail!(
        "当前 CPU 不支持 Xbox Series 游戏所需的 AVX2 指令集。\
         若正使用 Intel SDE 等 CPU 模拟器，可设置 {SKIP_CPU_CHECK_ENV}=1 跳过检查。"
    );
}

/// Pre-flight check before executing title code: Xbox Series binaries are
/// compiled for Zen 2 and require AVX2.
#[cfg(windows)]
fn check_cpu_features() -> Result<()> {
    #[cfg(target_arch = "x86_64")]
    let has_avx2 = std::arch::is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    let has_avx2 = true;
    let skip = std::env::var(SKIP_CPU_CHECK_ENV).ok();
    check_cpu_features_with(has_avx2, skip.as_deref())
}

#[cfg(windows)]
fn pc_if_needed(requested: bool, dlss_supported: bool, init: impl FnOnce() -> Result<(), String>) -> Result<bool, String> {
    if requested && !dlss_supported { init().map(|()| true) } else { Ok(false) }
}

/// A renderer-7 patch on Series X is safe only with a validated host SR. The stock
/// Series S renderer already supplies 1280x720 → 1920x1080 when no host SR exists.
#[cfg(windows)]
fn scale(host_sr: bool, needs_inputs: bool, console: ConsoleModel, mode: victory_hle::streamline::Mode) -> Option<victory_hle::streamline::Mode> {
    if host_sr { Some(mode) } else if needs_inputs && console == ConsoleModel::SeriesS {
        Some(victory_hle::streamline::Mode::Quality)
    } else { None }
}

#[cfg(windows)]
fn prepare_graphics(console: ConsoleModel, native_1440p: bool) -> Result<Option<victory_hle::streamline::Mode>> {
    use victory_hle::streamline::{self, Asked, Mode};
    let mut asked = Asked::from_env().map_err(anyhow::Error::msg).context("升频或帧生成的启动设置无效")?;
    let on = |name| std::env::var_os(name).is_some_and(|v| v == "1");
    // High-level off clears both SR (and legacy FG) requests in play::prepare.
    // Do not infer an AMD request from missing/disabled Streamline alone.
    let pc_requested = on("VICTORY_PC_FSR");
    if pc_requested && let Ok(name) = std::env::var("VICTORY_DLSS_MODE") {
        asked.mode = Mode::from_name(&name).with_context(|| format!("无效的升频模式：{name}"))?;
    }
    if asked.mode == Mode::Dlaa && (console == ConsoleModel::SeriesS || !native_1440p) {
        println!("升频           此档位没有足够的全分辨率场景空间，改用质量模式");
        asked.mode = Mode::Quality;
    }
    let available = streamline::init(&asked);
    let pc = pc_if_needed(pc_requested, available.dlss, || {
        let output = if console == ConsoleModel::SeriesS { [1920, 1080] } else if native_1440p { [2560, 1440] } else { [3840, 2160] };
        let dir = streamline::fidelityfx_dir().ok_or("无法确定 FidelityFX SDK 目录")?;
        victory_hle::modules::fidelityfx::init_pc(&dir, asked.mode.render_size(output), output)
    }).unwrap_or_else(|e| {
        println!("升频           PC FidelityFX 不可用：{e}；保留游戏自身的升频路径");
        false
    });
    let inputs = available.framegen || available.fsr_framegen || on("VICTORY_FSR_PATH");
    let mode = scale(available.dlss || pc, inputs, console, asked.mode);
    if inputs && !available.dlss && !pc {
        if console == ConsoleModel::SeriesX {
            println!("升频           Series X 保留原渲染路径：没有可用的宿主升频，不能让游戏自带 FidelityFX 处理此尺寸；没有输入时不插帧");
        } else {
            println!("升频           Series S 使用游戏自带 FidelityFX 的 1280×720 → 1920×1080 路径");
        }
    }
    if asked.any() || pc_requested || inputs {
        println!("图形           超分：{}；帧生成：{}",
            if available.dlss { "DLSS" } else if pc { "PC FidelityFX（已验证提供程序）" } else { "游戏自身" },
            if available.framegen { "DLSS（待实际提交）" } else if available.fsr_framegen { "FidelityFX（待实际提交）" } else { "关闭" });
    }
    Ok(mode)
}

#[cfg(windows)]
pub fn run(exe: &Path, unimplemented: Unimplemented, strict: bool, execute: bool, console: ConsoleModel) -> Result<()> {
    use std::sync::Arc;
    use victory_hle::{HleResolver, HostPolicy};
    use victory_loader::{BindReport, UnimplementedPolicy, WithTitleDlls};

    if execute {
        check_cpu_features()?;
    }
    let render_1080p = std::env::var("VICTORY_RENDER_1080P").as_deref() == Ok("1");
    let native_1440p = render_1080p || std::env::var("VICTORY_NATIVE_1440P").as_deref() == Ok("1");
    anyhow::ensure!(
        !native_1440p || console == ConsoleModel::SeriesX,
        "1440p 输出需要 Series X 档位。请使用 --console series-x，或关闭 VICTORY_NATIVE_1440P 和 VICTORY_RENDER_1080P。"
    );
    // A title that relaunched itself: the old process must be gone first.
    victory_hle::modules::lifecycle::wait_for_previous();
    let cfg = victory_core::Config::load().context("无法读取启动配置；请检查 victory.toml 和 VICTORY_CONFIG 等路径设置")?;
    let cache_dir = |sub: &str| {
        cfg.cache_subdir(sub)
            .with_context(|| format!("无法准备缓存目录：{}", cfg.cache_dir.join(sub).display()))
    };
    let data_dir = |sub: &str| {
        cfg.data_subdir(sub)
            .with_context(|| format!("无法准备游戏数据目录：{}", cfg.data_dir.join(sub).display()))
    };
    victory_hle::console::set(console.into()); // also applies to any SDK-triggered first device creation
    // Bind-only run never initializes either SDK or creates a render device, even with
    // inherited graphics settings. During execution use only the real feature results.
    let upscaler = if execute { prepare_graphics(console, native_1440p)? } else { None };
    let original = std::fs::read(exe).with_context(|| format!("无法读取游戏入口文件：{}", exe.display()))?;
    let mut prepared = victory_loader::prepare(&original)
        .with_context(|| format!("无法解析或准备游戏映像，请确认这是 Xbox Series 版游戏入口：{}", exe.display()))?;
    let hash = prepared.original_hash.to_hex();
    match victory_game::identify(&hash) {
        Some(build) => println!("build          {} ({hash})", build.label),
        None => println!("build          unknown ({hash})"),
    }

    // Only the opt-in Series X output patch changes the stock display mode.
    let images = if native_1440p {
        if render_1080p && upscaler.is_some() {
            println!("display        VICTORY_RENDER_1080P is left out: VICTORY_DLSS_MODE sets the scene's size");
        }
        let (w, h) = native_1440p::prepare(&mut prepared, render_1080p && upscaler.is_none())
            .with_context(|| format!("无法为此游戏映像启用 1440p 输出：{}", exe.display()))?;
        let (out_w, out_h) = (native_1440p::WIDTH, native_1440p::HEIGHT);
        // SAFETY: the display mode and draw path read these only once the title starts.
        unsafe {
            std::env::set_var("VICTORY_DISPLAY_MODE", format!("{out_w}x{out_h}"));
            std::env::set_var("VICTORY_NATIVE_1440P", "1");
        }
        let dir = if let Some(mode) = upscaler {
            let detail = native_1440p::prepare_upscaler(&mut prepared, mode);
            match detail {
                Ok(()) => {
                    let [rw, rh] = mode.render_size([out_w, out_h]);
                    println!("display        {out_w}x{out_h} SDR, scene {rw}x{rh} through the title's FidelityFX path ({})", mode.name());
                    format!("images/native-1440p-upscaler-{}-sdr", mode.name())
                }
                Err(e) => {
                    println!("upscaling      未能启用游戏的 FidelityFX 路径，将继续加载：{e:#}");
                    println!("display        {out_w}x{out_h} SDR, scene {w}x{h}");
                    "images/native-1440p-sdr".to_owned()
                }
            }
        } else {
            println!("display        {out_w}x{out_h} SDR, scene {w}x{h}");
            if render_1080p { "images/1080p-to-1440p-sdr" } else { "images/native-1440p-sdr" }.to_owned()
        };
        cache_dir(&dir)?
    } else if let Some(mode) = upscaler {
        match native_1440p::prepare_upscaler(&mut prepared, mode) {
            Ok(()) => {
                println!("display        the title's output, scene at {} of it through its FidelityFX path ({})", mode.scale(), mode.name());
                cache_dir(&format!("images/upscaler-{}", mode.name()))?
            }
            Err(e) => {
                println!("upscaling      未能启用游戏的 FidelityFX 路径，将继续加载：{e:#}");
                cache_dir("images")?
            }
        }
    } else {
        cache_dir("images")?
    };
    victory_hle::modules::d3d12x::use_shader_cache(cache_dir("shaders")?);
    let image = victory_loader::load(&prepared, &images)
        .with_context(|| format!("无法加载游戏映像：{}（映像缓存目录：{}）", exe.display(), images.display()))?;
    // The program is mapped from the copy `load` wrote: the file's bytes
    // and their patched copy are not read again, and were held for the
    // whole run (two blocks of 114.7 MB each for the title, in
    // physical memory: run 65's memory map).
    let image_name = prepared.file_name();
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
    let storage = data_dir(&format!("{:08X}/storage", title.id))?;
    println!(
        "title          {:08X}, storage {} ({} MB)",
        title.id,
        storage.display(),
        title.storage_bytes >> 20
    );
    // The console's fixed drives: the package as `G:`, temporary files `T:`.
    victory_hle::modules::files::mount_at('G', title_dir);
    let temp = data_dir(&format!("{:08X}/temp", title.id))?;
    victory_hle::modules::files::mount_at('T', &temp);
    victory_hle::runtime::set_title(victory_hle::runtime::Title { storage, ..title });
    println!("console        {}", victory_hle::console::current().name());
    let dlls = victory_loader::load_title_dlls(image.info(), title_dir, &images, &wanted)
        .with_context(|| format!("无法加载游戏目录中的依赖 DLL：{}", title_dir.display()))?;
    for (name, dll) in &dlls {
        println!("title dll      {name} at {:#x}", dll.base());
        victory_hle::runtime::set_image_path(dll.base(), &title_dir.join(name));
    }
    let imported: Vec<&str> = image
        .info()
        .imports
        .iter()
        .map(|m| m.dll.as_str())
        .collect();
    let mapped: Vec<&str> = dlls.iter().map(|(name, _)| name.as_str()).collect();
    let absent = absent_title_dlls(&imported, &mapped, &wanted);
    if !absent.is_empty() {
        let message = format!(
            "目录“{}”中缺少游戏所需的 DLL：{}。系统和 VIctory 均不提供这些文件，请从自己的完整游戏包中补齐。",
            title_dir.display(),
            absent.join(", "),
        );
        // None of their imports can be bound, so the title stops at its first
        // call into one (the title 1.0.2.1 at +0x2237178 during
        // System Init, #930) with nothing saying why. Stubs only if asked for.
        if execute && matches!(unimplemented, Unimplemented::Trap) {
            anyhow::bail!("{message}（仅用于诊断：run --unimplemented zero 可尝试继续，但不能补全缺失的功能。）");
        }
        println!("missing dlls   {message}");
    }

    let policy = match unimplemented {
        Unimplemented::Trap => UnimplementedPolicy::Trap,
        Unimplemented::Zero => UnimplementedPolicy::ReturnZero,
    };
    let with_dlls = WithTitleDlls {
        inner: &resolver,
        dlls: &dlls,
    };
    // The title's Bink exports go through the movie skipper when
    // VICTORY_SKIP_BINK asks for it (bound as before otherwise); beneath
    // the FidelityFX interposer, which only looks at its own DLL.
    let with_dlls = victory_hle::modules::bink::SkipMovies { inner: &with_dlls };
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
        let report = dll.bind_imports(&with_dlls, policy)
            .with_context(|| format!("无法为游戏 DLL 绑定导入函数：{}", title_dir.join(name).display()))?;
        show(name, report);
    }
    let exe_name = exe.file_name().unwrap_or_default().to_string_lossy();
    // The title's FidelityFX calls go through ours when DLSS or frame
    // generation is on (bound as before otherwise).
    let interposed = victory_hle::modules::fidelityfx::Interpose { inner: &with_dlls };
    let report = image.bind_imports(&interposed, policy)
        .with_context(|| format!("无法为游戏入口绑定导入函数：{}", exe.display()))?;
    show(&exe_name, report);
    if execute {
        let size = image.info().size_of_image as usize;
        // SAFETY: the image stays mapped, and nothing of it has run yet.
        unsafe { victory_loader::write_sites::apply_asked(&image_name, image.base(), size) };
    }
    // The frame rate (VICTORY_FRAME_INTERVAL_MS, off without it): our frame
    // clock ticks at that interval (victory-gpu), and the title is given
    // the matching rate in place of its setting's 30 (VICTORY_TITLE_FPS
    // overrides it; `off` leaves the title alone).
    #[cfg(windows)]
    if execute && let Some(ms) = victory_loader::frame_rate::asked_interval_ms() {
        use victory_loader::frame_rate::{Patched, SITES, apply, title_interval_us, title_rate};
        let asked = std::env::var("VICTORY_TITLE_FPS").ok();
        match title_rate(ms, asked.as_deref()) {
            Some(rate) => {
                let size = image.info().size_of_image as usize;
                // SAFETY: the image stays mapped and nothing of it has run yet.
                let done = unsafe { apply(image.base(), size, rate, &SITES) };
                let patched = done.iter().filter(|d| **d == Patched::Done).count();
                println!(
                    "frame rate: our clock {ms} ms; the title's rate {rate} ({patched} of {} reads of its setting patched; it asks for {} us at 60 Hz)",
                    SITES.len(),
                    title_interval_us(rate, false)
                );
            }
            None => println!("frame rate: our clock {ms} ms; the title's own rate (30) left as it is"),
        }
    }
    if !execute {
        println!("加载检查完成，未执行游戏。若要启动，请添加 --execute。");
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
    let main = unsafe { Arc::new(image).spawn_main(dlls) }
        .with_context(|| format!("无法启动游戏主线程：{}", exe.display()))?;
    let code = main
        .join()
        .map_err(|_| anyhow::anyhow!("游戏主线程异常终止：{}", exe.display()))?
        .with_context(|| format!("初始化或执行游戏失败：{}", exe.display()))?;
    println!("游戏已退出，退出码：{code}（0x{code:08X}）");
    Ok(())
}

/// The debugging aids (README): scheduled stack dumps, watched values and
/// memory saved on a crash.
#[cfg(all(windows, feature = "diagnostics"))]
fn diagnostics(image: &victory_loader::LoadedImage, cfg: &victory_core::Config) {
    victory_loader::dump_stacks_on_schedule();
    victory_loader::profile_on_schedule(victory_hle::frame_phase);
    victory_hle::modules::audio::capture::start();
    watch(image.base(), image.info().size_of_image as usize);
    timers(image.base(), image.info().size_of_image as usize);
    poke(image.base(), image.info().size_of_image as usize);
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

/// Debugging aid: `VICTORY_TIMER_LOG=1` logs the title's timers once a
/// second (`victory_loader::frame_rate`): its frame time and limiter flag,
/// and each timer's two times, step in seconds and in milliseconds. Whether
/// game time keeps to the wall clock at any frame rate is read from these.
#[cfg(all(windows, feature = "diagnostics"))]
fn timers(base: usize, size: usize) {
    use victory_loader::frame_rate::{FRAME_US, LIMITER_ON, TIMERS};
    if std::env::var("VICTORY_TIMER_LOG").ok().as_deref() != Some("1") {
        return;
    }
    if TIMERS.iter().chain([&FRAME_US, &LIMITER_ON]).any(|&rva| rva + 0x14 > size) {
        return;
    }
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        let u32_at = |rva: usize| {
            // SAFETY: inside the mapped image (checked above), title data.
            unsafe { ((base + rva) as *const u32).read_volatile() }
        };
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let timers: Vec<String> = TIMERS
                .iter()
                .map(|&t| {
                    let step = f32::from_bits(u32_at(t + 0xc));
                    format!("{} {} {step:.4} {}", u32_at(t), u32_at(t + 4), u32_at(t + 0x10))
                })
                .collect();
            eprintln!(
                "VIctory: the title's timers at {} ms: frame_us {} limiter {} frames {}; timers (time ms, frames, step s, step ms): {}",
                start.elapsed().as_millis(),
                u32_at(FRAME_US),
                u32_at(LIMITER_ON) & 0xff,
                victory_hle::frames_begun(),
                timers.join(" | ")
            );
        }
    });
}

/// Debugging aid: `VICTORY_POKE=<rva>:<byte>,...` (hex) writes the byte at
/// each title+rva twice a second. A title that ends itself when its main
/// loop has not ticked for a while (the title: 30 s) runs on
/// through slower frames with its tick flag poked. The address must be
/// writable title data.
#[cfg(all(windows, feature = "diagnostics"))]
fn poke(base: usize, size: usize) {
    let Ok(list) = std::env::var("VICTORY_POKE") else {
        return;
    };
    let hex = |s: &str| usize::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
    let pokes: Vec<(usize, u8)> = list
        .split(',')
        .filter_map(|p| p.split_once(':'))
        .filter_map(|(rva, byte)| Some((hex(rva)?, u8::try_from(hex(byte)?).ok()?)))
        .filter(|&(rva, _)| rva < size)
        .collect();
    std::thread::spawn(move || {
        loop {
            for &(rva, byte) in &pokes {
                // SAFETY: a byte inside the mapped image, checked above.
                unsafe { ((base + rva) as *mut u8).write_volatile(byte) };
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}

/// DLLs the host or our runtime provide are never taken from the title.
#[cfg(windows)]
fn title_dll(host: &victory_hle::HostPolicy, dll: &str) -> bool {
    !host.allows(dll) && !victory_hle::registry().iter().any(|m| m.serves(dll))
}

/// The DLLs among `imported` (the main image's static imports) that must
/// come from the title's folder (`wanted`) but were not mapped from it:
/// none of their imports can be bound. Each named once, case ignored.
#[cfg(any(windows, test))]
fn absent_title_dlls(
    imported: &[&str],
    mapped: &[&str],
    wanted: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut absent: Vec<String> = Vec::new();
    for &dll in imported {
        let known = |list: &[&str]| list.iter().any(|m| m.eq_ignore_ascii_case(dll));
        if wanted(dll) && !known(mapped) && !absent.iter().any(|a| a.eq_ignore_ascii_case(dll)) {
            absent.push(dll.to_owned());
        }
    }
    absent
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
                )
                .with_context(|| format!("无法动态加载游戏 DLL：{}", self.title_dir.join(file).display()))?;
                let hle = victory_hle::HleResolver::new(self.host.clone());
                let old = victory_loader::WithTitleDlls {
                    inner: &hle,
                    dlls: &mapped,
                };
                let resolver = victory_loader::WithTitleDlls {
                    inner: &old,
                    dlls: &new,
                };
                // As at startup: Bink imports of DLLs loaded later too
                // (VICTORY_SKIP_BINK; bound as before otherwise).
                let resolver = victory_hle::modules::bink::SkipMovies { inner: &resolver };
                for (name, dll) in &new {
                    println!(
                        "title dll      {name} at {:#x} (loaded by the title)",
                        dll.base()
                    );
                    let report = dll.bind_imports(&resolver, self.policy)
                        .with_context(|| format!("无法为动态加载的 DLL 绑定导入函数：{name}"))?;
                    show(name, report);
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
                    .map(|e| (i, e.context(format!("初始化 DLL 失败：{name}"))))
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

#[cfg(test)]
mod absent_tests {
    use super::absent_title_dlls;

    #[test]
    fn title_dlls_missing_from_the_folder_are_named_once() {
        // The host provides kernel32, our runtime d3d12_xs; the rest are the
        // title's own (#930: the four DLLs beside the executable missing).
        let wanted = |dll: &str| {
            !["KERNEL32.dll", "d3d12_xs.dll"]
                .iter()
                .any(|h| h.eq_ignore_ascii_case(dll))
        };
        let imported = [
            "KERNEL32.dll",
            "d3d12_xs.dll",
            "XboxBvhBuilder.dll",
            "MSVCP140.dll",
            "Bink2Scarlett.dll",
            "xboxbvhbuilder.dll",
        ];
        let mapped = ["msvcp140.dll"];
        assert_eq!(
            absent_title_dlls(&imported, &mapped, &wanted),
            ["XboxBvhBuilder.dll", "Bink2Scarlett.dll"]
        );
    }

    #[test]
    fn a_complete_package_has_nothing_absent() {
        let wanted = |dll: &str| dll.starts_with("Title");
        assert!(absent_title_dlls(&["Title.dll", "Host.dll"], &["TITLE.DLL"], &wanted).is_empty());
        assert!(absent_title_dlls(&[], &[], &wanted).is_empty());
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::sync::{Arc, Mutex};

    #[test]
    fn pc_fsr_probes_only_when_requested_and_dlss_did_not_pass_runtime_check() {
        for (requested, dlss) in [(false, false), (true, true), (false, true)] {
            assert!(!super::pc_if_needed(requested, dlss, || panic!("must not touch the PC SDK")).unwrap());
        }
        assert!(super::pc_if_needed(true, false, || Ok(())).unwrap());
        assert!(super::pc_if_needed(true, false, || Err("无可用提供程序".into())).is_err());
    }

    #[test]
    fn guest_tables_are_never_selected_at_series_x_dimensions() {
        use victory_hle::streamline::Mode::*;
        use super::ConsoleModel::{SeriesS, SeriesX};
        for requested in [Dlaa, Quality, Balanced, Performance, UltraPerformance] {
            assert_eq!(super::scale(false, true, SeriesX, requested), None);
            assert_eq!(super::scale(false, true, SeriesS, requested), Some(Quality));
            assert_eq!(super::scale(true, false, SeriesX, requested), Some(requested));
            assert_eq!(super::scale(false, false, SeriesS, requested), None);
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

    #[test]
    fn cpu_feature_check_matches_host() {
        let skip = std::env::var(super::SKIP_CPU_CHECK_ENV).ok();
        #[cfg(target_arch = "x86_64")]
        let expected_ok =
            std::arch::is_x86_feature_detected!("avx2") || skip.as_deref() == Some("1");
        #[cfg(not(target_arch = "x86_64"))]
        let expected_ok = true;
        assert_eq!(super::check_cpu_features().is_ok(), expected_ok);
    }
}

#[cfg(test)]
mod cpu_check_tests {
    use super::{SKIP_CPU_CHECK_ENV, check_cpu_features_with};

    #[test]
    fn avx2_present_passes() {
        assert!(check_cpu_features_with(true, None).is_ok());
        assert!(check_cpu_features_with(true, Some("0")).is_ok());
        assert!(check_cpu_features_with(true, Some("1")).is_ok());
    }

    #[test]
    fn avx2_missing_fails_with_clear_error() {
        for skip in [None, Some(""), Some("0"), Some("true")] {
            let err = check_cpu_features_with(false, skip).unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains("AVX2"), "unexpected error: {msg}");
            assert!(msg.contains("Xbox Series"), "unexpected error: {msg}");
            assert!(msg.contains(SKIP_CPU_CHECK_ENV), "unexpected error: {msg}");
        }
    }

    #[test]
    fn skip_env_var_bypasses_missing_avx2() {
        assert!(check_cpu_features_with(false, Some("1")).is_ok());
    }
}

#[cfg(not(windows))]
pub fn run(_: &Path, _: Unimplemented, _: bool, _: bool, _: ConsoleModel) -> Result<()> {
    anyhow::bail!("加载和执行 Xbox Series 游戏需要 Windows。")
}
