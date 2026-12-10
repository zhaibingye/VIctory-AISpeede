//! `victory play`, and `victory` started with no command at all (a double
//! click): the title with the settings this fork plays with, so that the
//! program alone, put beside the title's `game_scarlett_master.exe`, is all
//! there is to start. The default profile is Series S; Series X is selectable.
//!
//! Nothing is written beside the program or into the title's folder: the
//! settings the F1 menu saves (`victory-settings.txt`), the logs and NVIDIA's
//! files are kept under `%LOCALAPPDATA%\victory`, where the caches and the
//! saves already are.
//!
//! NVIDIA's DLSS and frame generation files are NVIDIA's and are not part of
//! this program. Only a start requesting these features can offer to
//! install them. SR and frame generation are selected independently; the
//! renderer makes the final SDK/driver capability checks.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use victory_hle::streamline::configured_plugin_dir;

mod adapter;
mod graphics;
use graphics::{Nvidia, resolve_settings};

use crate::{ConsoleChoice, ConsoleModel};

/// The title's executable, looked for beside this program.
const GAME: &str = "game_scarlett_master.exe";

/// `scripts\get-nvidia-sdks.ps1`, run by Windows PowerShell.
const FETCH: &[u8] = include_bytes!("../../../scripts/get-nvidia-sdks.ps1");

/// Path settings a start keeps from its surroundings; every other
/// `VICTORY_...` variable is cleared before the settings are put in (a
/// restart from the menu inherits the last run's).
const KEPT: &[&str] = &[
    "VICTORY_CONFIG",
    "VICTORY_GAME_DIR",
    "VICTORY_CACHE_DIR",
    "VICTORY_DATA_DIR",
    "VICTORY_STREAMLINE_DIR",
    "VICTORY_FIDELITYFX_DIR",
    "VICTORY_LOG",
];

const DLSS_MODES: [&str; 5] = ["off", "dlaa", "quality", "balanced", "performance"];

#[derive(clap::Args, Clone, Debug)]
pub(crate) struct Play {
    /// 游戏入口。不指定时优先使用 VICTORY_GAME_DIR，再检查启动器所在目录和当前目录。
    pub(crate) exe: Option<PathBuf>,
    #[command(flatten)]
    pub(crate) console: ConsoleChoice,
    #[command(flatten)]
    pub(crate) graphics: LaunchOptions,
}

/// One graphics profile for all normal ways of starting the game.
#[derive(clap::Args, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LaunchOptions {
    /// 超分辨率：自动（优先 DLSS，回退 PC FSR）、DLSS、PC FSR 或关闭。
    #[arg(long, value_parser = ["auto", "dlss", "fsr", "off"])]
    upscaler: Option<String>,
    /// 帧生成后端，不会自行开启帧生成；FSR 只支持 2 倍。
    #[arg(long, value_parser = ["auto", "dlss", "fsr"])]
    fg_type: Option<String>,
    /// 兼容旧 DLSS 档位；也可配合 --upscaler 指定画质。单独使用 off 沿用旧版全关语义。
    #[arg(long, value_parser = DLSS_MODES)]
    dlss: Option<String>,
    /// 启动时启用帧生成；每个渲染帧显示 2 至 6 帧（实际倍率取决于后端）。
    #[arg(long, value_parser = clap::value_parser!(u32).range(2..=6))]
    framegen: Option<u32>,
    /// 兼容旧参数。现在默认不为帧生成待命；不影响已开启的帧生成。
    #[arg(long)]
    no_framegen_ready: bool,
    /// 指定帧率上限（1000 表示不限；默认跟随游戏）。
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1000))]
    fps: Option<u32>,
    /// 为本次启动设置或覆盖开关，可重复使用：`--set VICTORY_X=1`。
    #[arg(long = "set", value_name = "NAME=VALUE")]
    more: Vec<String>,
}

/// `%LOCALAPPDATA%\victory`.
fn home() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).filter(|p| p.is_absolute())
        .context("无法确定设置和日志的位置，请设置 LOCALAPPDATA 为绝对路径")?;
    Ok(base.join("victory"))
}

/// The lines `NAME=value` of the menu's file.
fn parse_menu(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .filter(|(k, _)| {
            k.starts_with("VICTORY_") && k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        })
        .collect()
}

fn console_model(explicit: Option<ConsoleModel>, menu: &[(String, String)]) -> ConsoleModel {
    explicit.or_else(|| {
        match menu.iter().rev().find(|(k, _)| k == "VICTORY_MENU_CONSOLE").map(|(_, v)| v.as_str()) {
            Some("series-x") => Some(ConsoleModel::SeriesX),
            Some("series-s") => Some(ConsoleModel::SeriesS),
            _ => None,
        }
    }).unwrap_or_default()
}

/// `year-month-day-hour-minute-second` (UTC) of `seconds` since 1970.
fn stamp(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // (Howard Hinnant's civil-from-days.)
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// A new log file's name under `logs`, the ten newest of ours kept. The
/// process id is part of it: two starts in one second (a test beside a
/// player's own start, 2026-11-26) had the same name, and one of them was
/// left without a log.
fn log_file(logs: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(logs).with_context(|| format!("无法创建日志目录 {}", logs.display()))?;
    let mut old: Vec<PathBuf> = std::fs::read_dir(logs)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("play-")))
        .collect();
    old.sort();
    for gone in old.iter().rev().skip(9) {
        let _ = std::fs::remove_file(gone);
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Ok(logs.join(format!("play-{}-{}.log", stamp(now), std::process::id())))
}

/// Write the embedded script verbatim (including its UTF-8 BOM for Windows
/// PowerShell 5). Never overwrite a user's script in an explicit DLL folder.
fn fetch(dir: &Path) -> Result<()> {
    let script = std::env::temp_dir().join(format!("victory-get-dlss-{}.ps1", std::process::id()));
    let mut file = std::fs::File::create_new(&script).with_context(|| format!("无法创建 {}", script.display()))?;
    let result = (|| -> Result<()> {
        file.write_all(FETCH).with_context(|| format!("无法写入 {}", script.display()))?;
        drop(file);
        let status = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(&script)
            .arg("-BinDir").arg(dir).status().context("无法启动 Windows PowerShell")?;
        anyhow::ensure!(status.success(), "NVIDIA 组件安装失败，请查看上方提示");
        Ok(())
    })();
    let _ = std::fs::remove_file(&script);
    result
}

/// Explicit installation doesn't depend on a title, menu setting or earlier refusal.
pub(crate) fn get_dlss() -> Result<()> {
    let dir = configured_plugin_dir(None).context("请设置 LOCALAPPDATA 或 VICTORY_STREAMLINE_DIR 以指定安装位置")?;
    if Nvidia::ALL.installed_in(&dir) == Nvidia::ALL {
        println!("NVIDIA 组件已安装，无需下载：{}", dir.display());
        return Ok(());
    }
    fetch(&dir)?;
    anyhow::ensure!(Nvidia::ALL.installed_in(&dir) == Nvidia::ALL, "安装后仍缺少 NVIDIA 组件：{}", dir.display());
    Ok(())
}

/// Only called for missing plugins. Existing opt-outs and unattended starts
/// never invoke PowerShell. An empty line (or EOF/error) is *not* consent.
fn confirm_download(dir: &Path, missing: Nvidia) -> bool {
    let declined = home().ok().map(|p| p.join("nvidia-sdk").join("declined"));
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    prompt_download(dir, missing, interactive, declined.as_deref(), std::io::stdin().lock(), std::io::stdout().lock())
}

fn prompt_download(
    dir: &Path, missing: Nvidia, interactive: bool, declined: Option<&Path>,
    mut input: impl std::io::BufRead, mut output: impl Write,
) -> bool {
    let what = match (missing.dlss, missing.framegen) {
        (true, true) => "DLSS 超分及 DLSS 帧生成",
        (true, _) => "DLSS 超分",
        _ => "DLSS 帧生成",
    };
    if !interactive || declined.is_some_and(Path::is_file) {
        let _ = writeln!(output, "{} 中缺少{what}组件。本次跳过下载，可稍后运行 victory get-dlss。", dir.display());
        return false;
    }
    if writeln!(output, "{} 中缺少{what}组件。安装包约 263 MiB，来自 NVIDIA 官方 GitHub；官方源失败时会通过第三方代理 gh-proxy.com 重试一次，并验证相同的哈希和签名。文件受 NVIDIA 许可证约束。", dir.display()).is_err()
        || write!(output, "现在下载吗？仅输入 y 表示同意 [y/N] ").is_err() || output.flush().is_err() {
        return false;
    }
    let mut answer = String::new();
    if input.read_line(&mut answer).unwrap_or(0) == 0 { return false; }
    if answer.trim().eq_ignore_ascii_case("y") { return true; }
    if let Some(path) = declined && let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
        let _ = std::fs::write(path, "已跳过下载，可运行 victory get-dlss 安装。\r\n");
    }
    false
}

fn ensure_plugins(
    request: Nvidia, dir: &Path,
    confirm: impl FnOnce(&Path, Nvidia) -> bool, install: impl FnOnce(&Path) -> Result<()>,
) -> Nvidia {
    let mut found = request.installed_in(dir);
    let missing = request.missing(found);
    if missing.any() && confirm(dir, missing) {
        if let Err(e) = install(dir) { println!("{e:#}"); }
        // The installer can fail partway, or exit successfully without the
        // requested DLLs. Trust only a fresh per-feature check in this folder.
        found = request.installed_in(dir);
    }
    if request != found {
        println!("NVIDIA 组件未就绪：本次对缺少组件的功能尝试 FSR；另一项已就绪的功能不受影响。");
    }
    found
}

fn locate_dlss(request: Nvidia, named: Option<&Path>) -> Option<(PathBuf, Nvidia)> {
    let dir = configured_plugin_dir(named)?;
    let found = ensure_plugins(request, &dir, confirm_download, fetch);
    found.any().then_some((dir, found))
}

/// One resolver for explicit play, double-clicking the EXE, and the CMD
/// wrapper. A bad explicit path must not silently start another title.
fn title_path(explicit: Option<&Path>, game_dir: Option<&Path>, here: &Path, exists: impl Fn(&Path) -> bool) -> Result<PathBuf> {
    if let Some(exe) = explicit {
        anyhow::ensure!(
            exists(exe),
            "指定的游戏入口不是可用的文件：{}\n请核对文件路径（不是所在目录）。例如：victory.exe play \"D:\\你的游戏目录\\{GAME}\"",
            exe.display(),
        );
        return Ok(exe.to_path_buf());
    }
    if let Some(dir) = game_dir.filter(|p| !p.as_os_str().is_empty()) {
        let exe = dir.join(GAME);
        anyhow::ensure!(
            exists(&exe),
            "VICTORY_GAME_DIR 指向的目录中找不到可用的游戏入口：{}\n请把 VICTORY_GAME_DIR 改为包含 {GAME} 的目录，或直接运行 victory.exe play \"完整游戏入口路径\"。",
            exe.display(),
        );
        return Ok(exe);
    }
    let beside = here.join(GAME);
    let current = PathBuf::from(GAME);
    if exists(&beside) {
        return Ok(beside);
    }
    if exists(&current) {
        return Ok(current);
    }
    anyhow::bail!(
        "找不到游戏入口：已查找 {} 和当前目录中的 {GAME}。\n请指定你的游戏入口，例如：victory.exe play \"D:\\你的游戏目录\\{GAME}\"",
        beside.display(),
    )
}

/// Restarts through the normal settings layer, not through a shell. Runtime
/// command line overrides must not mask the newly saved F1 choices.
fn settings_restart_args(exe: &Path, legacy_flag: bool) -> Vec<std::ffi::OsString> {
    let mut args = vec!["play".into(), exe.as_os_str().to_owned()];
    if legacy_flag {
        args.push("--no-framegen-ready".into());
    }
    args
}

/// Returns the title's path, puts the settings into the environment and names
/// the log file (`VICTORY_LOG_FILE`). Called first thing, before any thread of
/// ours is started and before logging is set up.
pub(crate) fn prepare(
    explicit: Option<&Path>,
    o: &LaunchOptions,
    console: Option<ConsoleModel>,
    auto_restart: bool,
) -> Result<(PathBuf, ConsoleModel)> {
    let program = std::env::current_exe().context("无法确定启动器路径")?;
    let here = program.parent().map(Path::to_path_buf).unwrap_or_default();
    let game_dir = std::env::var_os("VICTORY_GAME_DIR").map(PathBuf::from);
    let exe = title_path(explicit, game_dir.as_deref(), &here, Path::is_file)?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    // (Windows' own long form `\\?\C:\...` back to the plain one.)
    let exe = PathBuf::from(exe.to_string_lossy().trim_start_matches(r"\\?\").to_owned());

    let home = home()?;
    std::fs::create_dir_all(&home).with_context(|| format!("无法创建设置目录 {}", home.display()))?;
    let menu_file = home.join("victory-settings.txt");
    let menu = parse_menu(&std::fs::read_to_string(&menu_file).unwrap_or_default());
    let model = console_model(console, &menu);
    let mut s = resolve_settings(o, &menu, adapter::probe, locate_dlss)?;
    s.insert("VICTORY_MENU_CONSOLE".to_owned(), model.arg().to_owned());
    s.insert("VICTORY_MENU_FILE".to_owned(), menu_file.to_string_lossy().into_owned());
    let log = log_file(&home.join("logs"))?;
    let line: Vec<String> = s.iter().map(|(k, v)| format!("{k}={v}")).collect();
    std::fs::write(&log, format!("# console={} build=release switches: {}\n", model.arg(), line.join(" ")))
        .with_context(|| format!("无法写入日志 {}", log.display()))?;
    println!("日志：{}", log.display());
    s.insert("VICTORY_LOG_FILE".to_owned(), log.to_string_lossy().into_owned());

    let leftover: Vec<String> = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| {
            let upper = k.to_ascii_uppercase();
            upper.starts_with("VICTORY_") && !KEPT.contains(&upper.as_str())
        })
        .collect();
    // SAFETY: the first thing this process does: no other thread of ours runs yet.
    unsafe {
        for k in leftover {
            std::env::remove_var(k);
        }
        for (k, v) in &s {
            std::env::set_var(k, v);
        }
    }
    // Custom loader and title arguments still require a manual restart.
    if auto_restart {
        victory_hle::modules::lifecycle::enable_settings_restart(settings_restart_args(
            &exe, o.no_framegen_ready,
        ));
    }
    Ok((exe, model))
}

/// After a start that went wrong in a window of its own (a double click):
/// the text stays until a key is pressed.
pub(crate) fn hold_window() {
    if std::io::stdin().is_terminal() {
        print!("按 Enter 键关闭窗口。");
        let _ = std::io::stdout().flush();
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn restart_passes_the_title_path_as_one_native_argument() {
        let exe = Path::new(r"D:\游戏 O'Brien & co\game.exe");
        let args = settings_restart_args(exe, true);
        assert_eq!(args.len(), 3);
        assert_eq!(args[0], "play");
        assert_eq!(args[1], exe.as_os_str());
        assert_eq!(args[2], "--no-framegen-ready");
        assert_eq!(settings_restart_args(exe, false), args[..2]);
    }

    #[test]
    fn title_resolution_honours_explicit_selection_and_rejects_wrong_roots() {
        let root = Path::new("own dump");
        let here = Path::new("launcher");
        let explicit = Path::new("named program");
        assert_eq!(title_path(Some(explicit), Some(root), here, |_| true).unwrap(), explicit);
        assert_eq!(title_path(None, Some(root), here, |_| true).unwrap(), root.join(GAME));
        let explicit_error = title_path(Some(explicit), Some(root), here, |p| p != explicit)
            .unwrap_err().to_string();
        assert!(explicit_error.contains("指定的游戏入口") && explicit_error.contains("victory.exe play"));
        assert!(explicit_error.contains(&explicit.display().to_string()));
        let directory_error = title_path(None, Some(root), here, |p| p != root.join(GAME))
            .unwrap_err().to_string();
        assert!(directory_error.contains("VICTORY_GAME_DIR") && directory_error.contains("包含"));
        assert!(directory_error.contains(&root.join(GAME).display().to_string()));
        let auto_error = title_path(None, None, here, |_| false).unwrap_err().to_string();
        assert!(auto_error.contains(&here.join(GAME).display().to_string()));
        assert!(auto_error.contains("当前目录") && auto_error.contains("victory.exe play"));
        assert_eq!(title_path(None, Some(Path::new("")), here, |_| true).unwrap(), here.join(GAME));
        assert_eq!(title_path(None, None, here, |p| p == Path::new(GAME)).unwrap(), Path::new(GAME));
    }

    fn settings(o: &LaunchOptions, menu: &[(String, String)], dir: Option<&Path>) -> BTreeMap<String, String> {
        resolve_settings(o, menu, || Nvidia::ALL, |wanted, _| dir.map(|d| (d.to_path_buf(), wanted))).unwrap()
    }

    fn options() -> LaunchOptions {
        LaunchOptions::default()
    }

    #[test]
    fn download_prompt_requires_a_terminal_and_an_explicit_y() {
        let ask = |tty, input: &[u8]| {
            let mut message = Vec::new();
            let ok = prompt_download(Path::new("sdk"), Nvidia::ALL, tty, None, input, &mut message);
            let text = String::from_utf8(message).unwrap();
            assert_eq!(text.contains("gh-proxy.com") && text.contains("[y/N]"), tty);
            ok
        };
        for answer in ["", "\n", "n\r\n", "maybe", "yes"] { assert!(!ask(true, answer.as_bytes())); }
        assert!(ask(true, b" Y\r\n"));
        assert!(!ask(false, b"y\n")); // a pipe is never consent
    }

    #[test]
    fn installation_failure_or_partial_success_never_loses_the_other_plugin() {
        let root = std::env::temp_dir().join(format!("victory-sdk-feature-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
        }
        let _cleanup = Cleanup(root.clone());
        let sr = Nvidia { dlss: true, framegen: false };
        let fg = Nvidia { dlss: false, framegen: true };
        for p in ["sl.interposer.dll", "sl.common.dll", "sl.dlss.dll", "nvngx_dlss.dll"] {
            std::fs::write(root.join(p), b"fixture").unwrap();
        }
        let no_fetch = |_: &Path| panic!("unexpected download");
        assert_eq!(ensure_plugins(sr, &root, |_, _| panic!("already installed"), no_fetch), sr);
        assert_eq!(ensure_plugins(Nvidia::ALL, &root, |_, missing| { assert_eq!(missing, fg); false }, no_fetch), sr);
        for failed in [true, false] {
            let found = ensure_plugins(Nvidia::ALL, &root, |_, missing| missing == fg, |_| {
                anyhow::ensure!(!failed, "both sources failed");
                Ok(()) // no files actually arrived
            });
            assert_eq!(found, sr);
        }
        let found = ensure_plugins(Nvidia::ALL, &root, |_, missing| missing == fg, |dir| {
            for p in ["sl.dlss_g.dll", "sl.reflex.dll", "sl.pcl.dll", "nvngx_dlssg.dll"] {
                std::fs::write(dir.join(p), b"fixture")?;
            }
            Ok(())
        });
        assert_eq!(found, Nvidia::ALL);
        std::fs::remove_file(root.join("sl.dlss.dll")).unwrap();
        assert_eq!(ensure_plugins(Nvidia::ALL, &root, |_, missing| { assert_eq!(missing, sr); false }, no_fetch), fg);
    }

    #[test]
    fn offline_installer_and_runtime_agree_on_the_directory() {
        use victory_hle::streamline::plugin_dir;
        let root = std::env::temp_dir().join(format!("victory-dlss-path-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap(); // never reuse or delete someone else's fixture
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
        }
        let _cleanup = Cleanup(root.clone());
        let default = root.join(r"victory\nvidia-sdk\Streamline\bin\x64");
        let custom = root.join("自定义 DLL");
        assert_eq!(plugin_dir(None, Some(&root)), Some(default.clone()));
        assert_eq!(plugin_dir(Some(Path::new("")), Some(&root)), Some(default.clone()));
        assert_eq!(plugin_dir(Some(&custom), None), Some(custom.clone()));
        assert_eq!(plugin_dir(None, Some(Path::new("relative"))), None);
        assert_eq!(plugin_dir(None, None), None);
        let script = root.join("embedded.ps1");
        assert!(FETCH.starts_with(b"\xef\xbb\xbf")); // required by Windows PowerShell 5
        std::fs::write(&script, FETCH).unwrap();
        let probe = |named: Option<&Path>, sdk: Option<&Path>| {
            let mut cmd = std::process::Command::new("powershell.exe");
            cmd.current_dir(&root).env("LOCALAPPDATA", &root).env_remove("VICTORY_STREAMLINE_DIR")
                .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&script).arg("-CheckOnly"); // missing files must never reach the network
            if let Some(path) = named { cmd.env("VICTORY_STREAMLINE_DIR", path); }
            if let Some(path) = sdk { cmd.arg("-To").arg(path); }
            cmd.output().unwrap().status.success()
        };
        assert!(!probe(None, None));
        std::fs::create_dir_all(&default).unwrap();
        for file in ["sl.interposer.dll", "sl.common.dll", "sl.dlss.dll", "sl.dlss_g.dll", "sl.reflex.dll",
                     "sl.pcl.dll", "nvngx_dlss.dll", "nvngx_dlssg.dll"] {
            std::fs::write(default.join(file), b"fixture").unwrap();
        }
        assert!(Nvidia::ALL.installed_in(&default) == Nvidia::ALL && probe(None, None));
        assert!(!probe(Some(&custom), None)); // don't fall back past an explicit directory
        assert!(probe(Some(&custom), Some(&root.join(r"victory\nvidia-sdk")))); // explicit -To wins
        std::fs::rename(&default, &custom).unwrap();
        assert!(probe(Some(&custom), None));

        // Standalone wrapper: invoke it from outside its folder. Forward
        // -CheckOnly (offline) and return the script's success/failure.
        let launcher = root.join("launcher");
        std::fs::create_dir_all(launcher.join("scripts")).unwrap();
        std::fs::write(launcher.join(r"scripts\get-nvidia-sdks.ps1"), FETCH).unwrap();
        std::fs::write(launcher.join("Get-NVIDIA-DLSS.cmd"), include_bytes!("../../../Get-NVIDIA-DLSS.cmd")).unwrap();
        let wrapper = |dir: &Path| std::process::Command::new("cmd.exe")
            .args(["/d", "/c", r"launcher\Get-NVIDIA-DLSS.cmd", "-CheckOnly"]).current_dir(&root)
            .env("LOCALAPPDATA", &root).env("VICTORY_STREAMLINE_DIR", dir).output().unwrap().status.success();
        assert!(wrapper(&custom));
        assert!(!wrapper(&default));
    }

    #[test]
    fn saved_graphics_switches_do_not_select_a_resolution_patch() {
        let menu = parse_menu(
            "# Saved by the F1 menu\r\nVICTORY_MENU_FRAMEGEN=6\r\nVICTORY_MENU_CONSOLE=series-x\r\n\
             VICTORY_MENU_RES=1080to1440\r\nVICTORY_MENU_DLSS=performance\r\nVICTORY_MENU_FPS=60\r\n\
             VICTORY_BVH_BUILDER=\r\nVICTORY_NEW=2\r\nVICTORY_FULLSCREEN=\r\nnot a setting=1\r\n",
        );
        let s = settings(&options(), &menu, Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        // Console selection is resolved separately. Old resolution hints must not silently patch the output.
        assert_eq!((get("VICTORY_MENU_CONSOLE"), get("VICTORY_MENU_RES")), (None, None));
        assert_eq!((get("VICTORY_RENDER_1080P"), get("VICTORY_NATIVE_1440P")), (None, None));
        assert_eq!((get("VICTORY_DLSS_MODE"), get("VICTORY_FRAMEGEN_X")), (Some("performance"), Some("6")));
        assert_eq!(get("VICTORY_TEXTURE_ROOM_PERCENT"), Some("80"));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), Some("16667"));
        // a switch with a value is set, an empty one unset; the menu's own choices are not switches
        assert_eq!((get("VICTORY_NEW"), get("VICTORY_FULLSCREEN")), (Some("2"), None));
        assert_eq!(get("VICTORY_BVH_BUILDER"), None);
        assert_eq!(get("VICTORY_MENU_FRAMEGEN"), Some("6"));
    }

    #[test]
    fn options_and_set_are_applied() {
        let mut o = options();
        (o.dlss, o.framegen, o.fps) = (Some("off".to_owned()), Some(4), Some(30));
        o.more = vec!["VICTORY_NEW = 2".to_owned()];
        let old_menu = parse_menu("VICTORY_MENU_DLSS=quality\nVICTORY_MENU_FRAMEGEN=6");
        let s = settings(&o, &old_menu, Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        // explicit off overrides the previous F1 choice; no DLSS, so no frame generation either
        assert_eq!((get("VICTORY_DLSS"), get("VICTORY_FRAMEGEN")), (None, None));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), Some("33333"));
        assert_eq!(get("VICTORY_NEW"), Some("2"));
    }

    #[test]
    fn normal_profile_keeps_bvh_opt_in_and_preserves_its_companion_settings() {
        let keys = ["VICTORY_BVH_JOINED_ARENA", "VICTORY_BVH_CPU_IMAGE",
                    "VICTORY_STREAM_SEND", "VICTORY_COMPARE_OWN_EXECUTE"];
        let defaults = settings(&options(), &[], None);
        for key in keys { assert_eq!(defaults[key], "1"); }
        assert_eq!(defaults["VICTORY_MENU_UPSCALER"], "auto");
        assert_eq!(defaults["VICTORY_MENU_FRAMEGEN"], "0");
        for key in ["VICTORY_BVH_BUILDER", "VICTORY_FRAMEGEN", "VICTORY_FSR_FRAMEGEN",
                    "VICTORY_PRELUDE_VALIDATE", "VICTORY_BVH_BUDGET_PROBE"] {
            assert!(!defaults.contains_key(key));
        }

        let menu = parse_menu("VICTORY_BVH_BUILDER=\nVICTORY_STREAM_SEND=0");
        let saved = settings(&options(), &menu, None);
        assert!(!saved.contains_key("VICTORY_BVH_BUILDER")); // F1's historical OFF token
        assert_eq!(saved["VICTORY_STREAM_SEND"], "0");
        let mut o = options();
        o.more = vec!["VICTORY_BVH_BUILDER=1".into(), "VICTORY_STREAM_SEND=1".into(),
                      "VICTORY_BVH_CPU_IMAGE=0".into()];
        let explicit = settings(&o, &menu, None);
        assert_eq!(explicit["VICTORY_BVH_BUILDER"], "1");
        for key in keys { assert_eq!(explicit[key], if key == "VICTORY_BVH_CPU_IMAGE" { "0" } else { "1" }); }
    }

    #[test]
    fn normal_run_and_play_accept_and_resolve_the_same_graphics_options() {
        use crate::{Cli, Command};
        use clap::Parser;
        let menu = parse_menu("VICTORY_MENU_FPS=60\r\nVICTORY_BVH_BUILDER=1\r\n");
        for flags in [
            &[][..],
            &["--dlss", "off", "--no-framegen-ready", "--fps", "30", "--set", "VICTORY_BVH_BUILDER=0"][..],
            &["--dlss", "performance", "--framegen", "3"][..],
            &["--upscaler", "off", "--fg-type", "fsr", "--framegen", "6"][..],
        ] {
            let play = Cli::try_parse_from(["victory", "play", "my game.exe"].into_iter().chain(flags.iter().copied())).unwrap();
            let run = Cli::try_parse_from(["victory", "run", "my game.exe", "--execute", "--console", "series-s"].into_iter().chain(flags.iter().copied())).unwrap();
            let Command::Play(play) = play.command else { panic!("expected play") };
            let Command::Run { execute: true, engine_defaults: false, graphics, .. } = run.command else { panic!("expected normal run") };
            assert_eq!(play.graphics, graphics);
            assert_eq!(settings(&play.graphics, &menu, Some(Path::new("sdk"))), settings(&graphics, &menu, Some(Path::new("sdk"))));
        }
        assert!(Cli::try_parse_from(["victory", "run", "game.exe", "--engine-defaults"]).is_err());
        for bad in [["--upscaler", "xyz"], ["--fg-type", "off"], ["--framegen", "7"]] {
            assert!(Cli::try_parse_from(["victory", "play"].into_iter().chain(bad)).is_err());
        }
    }

    #[test]
    fn console_defaults_to_series_s_and_explicit_flags_win_over_f1() {
        use crate::{Cli, Command};
        use clap::Parser;
        use ConsoleModel::{SeriesS, SeriesX};

        let saved = parse_menu("VICTORY_MENU_CONSOLE=series-x");
        assert_eq!(console_model(None, &[]), SeriesS);
        assert_eq!(console_model(None, &saved), SeriesX);
        assert_eq!(console_model(None, &parse_menu("VICTORY_MENU_CONSOLE=unknown")), SeriesS);
        for (flags, selected) in [
            (&[][..], None),
            (&["--console", "series-x"][..], Some(SeriesX)),
            (&["--console", "series-s"][..], Some(SeriesS)),
            (&["--series-s"][..], Some(SeriesS)),
        ] {
            let play = Cli::try_parse_from(["victory", "play"].into_iter().chain(flags.iter().copied())).unwrap();
            let run = Cli::try_parse_from(["victory", "run", "game.exe", "--execute", "--engine-defaults"].into_iter().chain(flags.iter().copied())).unwrap();
            let Command::Play(play) = play.command else { panic!("expected play") };
            let Command::Run { console, .. } = run.command else { panic!("expected run") };
            assert_eq!(play.console.selected(), selected);
            assert_eq!(console.selected(), selected);
            assert_eq!(console_model(play.console.selected(), &saved), selected.unwrap_or(SeriesX));
        }
        assert!(Cli::try_parse_from(["victory", "play", "--console", "series-x", "--series-s"]).is_err());
    }

    #[test]
    fn stamps_are_dates() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(1_795_753_200), "20261127-042000");
        assert_eq!(stamp(951_782_400), "20000229-000000");
    }
}
