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
//! fetch them from NVIDIA's own GitHub (`victory get-dlss` does it later);
//! without them the title runs with its own upscaling.

use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use victory_hle::streamline::{Mode, configured_plugin_dir, plan};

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
    /// 用 DLSS 替代游戏自身的升频（需要 NVIDIA 组件，默认关闭）。
    #[arg(long, value_parser = DLSS_MODES)]
    dlss: Option<String>,
    /// 启动时启用帧生成；每个渲染帧显示 2 至 6 帧。仅启用 DLSS 时，帧生成默认待命。
    #[arg(long, value_parser = clap::value_parser!(u32).range(2..=6))]
    framegen: Option<u32>,
    /// 不为帧生成待命（不影响已开启的帧生成）。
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Nvidia {
    dlss: bool,
    framegen: bool,
}

impl Nvidia {
    const ALL: Self = Self { dlss: true, framegen: true };

    fn installed(self, dir: &Path) -> bool {
        let has = |dll: &&str| dir.join(*dll).is_file();
        ["sl.interposer.dll", "sl.common.dll"].iter().all(has)
            && (!self.dlss || ["sl.dlss.dll", "nvngx_dlss.dll"].iter().all(has))
            && (!self.framegen || ["sl.dlss_g.dll", "sl.reflex.dll", "sl.pcl.dll", "nvngx_dlssg.dll"].iter().all(has))
    }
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

/// Start from the renderer's own defaults, as the old run did. Applying the
/// former play preset to both commands regressed cutscenes and room lighting.
/// Keep explicit and saved choices without adding implicit rendering switches.
fn resolve_settings(
    o: &LaunchOptions,
    menu: &[(String, String)],
    locate: impl FnOnce(Nvidia, Option<&Path>) -> Option<PathBuf>,
) -> Result<BTreeMap<String, String>> {
    let saved = |k: &str| menu.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let mut s = BTreeMap::new();
    for (k, v) in menu.iter().filter(|(k, _)| !k.starts_with("VICTORY_MENU_")) {
        if v.is_empty() {
            s.remove(k);
        } else {
            s.insert(k.clone(), v.clone());
        }
    }
    // A hand-edited/older menu file can contain raw switches too. A CLI
    // feature choice supersedes those; only this launch's --set can override it.
    if o.dlss.is_some() {
        s.remove("VICTORY_DLSS");
        s.remove("VICTORY_DLSS_MODE");
    }
    if o.framegen.is_some() || o.dlss.as_deref() == Some("off") {
        s.remove("VICTORY_FRAMEGEN");
        s.remove("VICTORY_FRAMEGEN_X");
    }
    for assignment in &o.more {
        let (k, v) = assignment.split_once('=').context("--set 需要 NAME=VALUE")?;
        anyhow::ensure!(!k.trim().is_empty(), "--set 缺少变量名");
        // Windows environment keys are case-insensitive; the last --set wins.
        s.insert(k.trim().to_ascii_uppercase(), v.trim().to_owned());
    }

    let fps = saved("VICTORY_MENU_FPS").and_then(|f| f.parse::<u32>().ok())
        .filter(|f| (1..=1000).contains(f)).or(o.fps);
    if let Some(fps) = fps {
        s.entry("VICTORY_FRAME_INTERVAL_US".to_owned())
            .or_insert_with(|| (1_000_000.0 / f64::from(fps)).round().to_string());
    }
    s.insert("VICTORY_MENU_FPS".to_owned(), fps.unwrap_or(30).to_string());

    // Resolve the actual runtime switches *before* any SDK lookup or prompt.
    // MODE, PRESET, DIR and FRAMEGEN_X are modifiers, not feature requests.
    let mode = s.get("VICTORY_MENU_DLSS").map(String::as_str).or(o.dlss.as_deref())
        .or_else(|| saved("VICTORY_MENU_DLSS")).filter(|m| DLSS_MODES.contains(m)).unwrap_or("off");
    let dlss = s.get("VICTORY_DLSS").map_or(mode != "off", |v| v == "1");
    let menu_x = |v: &str| v.parse::<u32>().ok().filter(|n| (1..=6).contains(n)).map(|n| n.max(2));
    let explicit_off = s.get("VICTORY_MENU_DLSS").map(String::as_str).or(o.dlss.as_deref()) == Some("off");
    let times = if explicit_off {
        None // --dlss off also cancels high-level frame generation from an old F1 profile.
    } else if let Some(v) = s.get("VICTORY_MENU_FRAMEGEN") {
        menu_x(v)
    } else {
        o.framegen.or_else(|| saved("VICTORY_MENU_FRAMEGEN").and_then(menu_x))
    };
    // Standby belongs to the launcher's DLSS profile, not a raw
    // --set VICTORY_DLSS=1. The latter enables only the named engine feature.
    let standby = dlss && mode != "off" && !o.no_framegen_ready;
    let planned_x = times.or(standby.then_some(0)); // ready, not generating
    let framegen = s.get("VICTORY_FRAMEGEN").map_or(planned_x.is_some(), |v| v == "1");
    let mut shown_mode = "off";
    let mut shown_x = 0;
    if dlss || framegen {
        let mode = s.get("VICTORY_DLSS_MODE").map(String::as_str)
            .unwrap_or(if mode != "off" { mode } else if dlss { "quality" } else { "dlaa" });
        let mode = Mode::from_name(mode).with_context(|| format!("无效的 VICTORY_DLSS_MODE：{mode}"))?;
        if let Some(p) = s.get("VICTORY_DLSS_PRESET") {
            anyhow::ensure!(plan::preset(p).is_some(), "无效的 VICTORY_DLSS_PRESET：{p}");
        }
        let dir = s.get("VICTORY_STREAMLINE_DIR").map(Path::new);
        if let Some(dir) = locate(Nvidia { dlss, framegen }, dir) {
            s.insert("VICTORY_STREAMLINE_DIR".into(), dir.to_string_lossy().into_owned());
            if dlss {
                shown_mode = mode.name();
                s.insert("VICTORY_DLSS".into(), "1".into());
                s.insert("VICTORY_DLSS_MODE".into(), shown_mode.into());
            }
            if framegen {
                shown_x = s.get("VICTORY_FRAMEGEN_X").map_or(planned_x.unwrap_or(2), |v| {
                    v.parse::<u32>().map_or(2, |n| if n == 0 { 0 } else { n.clamp(2, 6) })
                });
                s.insert("VICTORY_FRAMEGEN".into(), "1".into());
                s.insert("VICTORY_FRAMEGEN_X".into(), shown_x.to_string());
                // Leave room for the models; standby uses less memory.
                s.entry("VICTORY_TEXTURE_ROOM_PERCENT".into())
                    .or_insert_with(|| (if shown_x == 0 { "86" } else { "80" }).into());
            }
        } else {
            // Also strip raw --set enables, so the runtime won't try the missing SDK again.
            s.remove("VICTORY_DLSS");
            s.remove("VICTORY_FRAMEGEN");
        }
    }
    s.insert("VICTORY_MENU_DLSS".into(), shown_mode.into());
    s.insert("VICTORY_MENU_FRAMEGEN".into(), shown_x.to_string());
    Ok(s)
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
    if Nvidia::ALL.installed(&dir) {
        println!("NVIDIA 组件已安装，无需下载：{}", dir.display());
        return Ok(());
    }
    fetch(&dir)
}

/// Called only on an effective request, with the final --set directory (if any).
fn locate_dlss(request: Nvidia, named: Option<&Path>) -> Option<PathBuf> {
    let dir = configured_plugin_dir(named)?;
    if request.installed(&dir) {
        return Some(dir);
    }
    let declined = home().ok()?.join("nvidia-sdk").join("declined");
    if declined.is_file() || !std::io::stdin().is_terminal() {
        println!("{} 中缺少 NVIDIA 组件，本次不启用 DLSS 和帧生成。如需安装到此目录，可将 VICTORY_STREAMLINE_DIR 指向它后运行 victory get-dlss。", dir.display());
        return None;
    }
    println!("{} 中缺少 NVIDIA 组件。可从 NVIDIA 官方 GitHub 下载（约 70 MB），文件受 NVIDIA 许可证约束。", dir.display());
    print!("现在下载吗？[y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).unwrap_or(0) == 0 {
        return None;
    }
    if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes" | "是") {
        if let Some(parent) = declined.parent() {
            let _ = std::fs::create_dir_all(parent);
            let _ = std::fs::write(declined, "已跳过下载，可运行 victory get-dlss 安装。\r\n");
        }
        println!("已跳过下载，本次使用游戏自身的升频。");
        return None;
    }
    if let Err(e) = fetch(&dir) {
        println!("{e:#}。本次不启用 DLSS 和帧生成。");
        None
    } else {
        Some(dir)
    }
}

/// One resolver for explicit play, double-clicking the EXE, and the CMD
/// wrapper. A bad explicit path must not silently start another title.
fn title_path(explicit: Option<&Path>, game_dir: Option<&Path>, here: &Path, exists: impl Fn(&Path) -> bool) -> Result<PathBuf> {
    let selected = explicit.map(Path::to_path_buf).or_else(|| game_dir.filter(|p| !p.as_os_str().is_empty()).map(|p| p.join(GAME)));
    if let Some(exe) = selected {
        anyhow::ensure!(exists(&exe), "找不到游戏入口：{}", exe.display());
        return Ok(exe);
    }
    [here.join(GAME), PathBuf::from(GAME)].into_iter().find(|p| exists(p)).with_context(|| {
        format!("启动器目录和当前目录中均未找到 {GAME}。请将 VICTORY_GAME_DIR 设为你自己的游戏目录，或运行 `victory play <游戏入口路径>`")
    })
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
    let mut s = resolve_settings(o, &menu, locate_dlss)?;
    s.insert("VICTORY_MENU_CONSOLE".to_owned(), model.arg().to_owned());
    // Where the menu saves, and how it starts the title again (`--set` is not carried over).
    let quoted = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "''"));
    s.insert("VICTORY_MENU_FILE".to_owned(), menu_file.to_string_lossy().into_owned());
    // Normal run and play restart through the same entry. Debug runs with
    // custom loader or title arguments must be restarted manually, lest F1
    // silently discard those arguments.
    if auto_restart {
        s.insert("VICTORY_MENU_PLAY".to_owned(), program.to_string_lossy().into_owned());
        s.insert(
            "VICTORY_MENU_ARGS".to_owned(),
            format!("play {}{}", quoted(&exe), if o.no_framegen_ready { " --no-framegen-ready" } else { "" }),
        );
    } else {
        s.remove("VICTORY_MENU_PLAY");
        s.remove("VICTORY_MENU_ARGS");
    }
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

    #[test]
    fn title_resolution_honours_explicit_selection_and_rejects_wrong_roots() {
        let root = Path::new("own dump");
        let here = Path::new("launcher");
        let explicit = Path::new("named program");
        assert_eq!(title_path(Some(explicit), Some(root), here, |_| true).unwrap(), explicit);
        assert_eq!(title_path(None, Some(root), here, |_| true).unwrap(), root.join(GAME));
        assert!(title_path(Some(explicit), Some(root), here, |p| p != explicit).is_err());
        assert!(title_path(None, Some(root), here, |p| p != root.join(GAME)).is_err());
        assert_eq!(title_path(None, Some(Path::new("")), here, |_| true).unwrap(), here.join(GAME));
        assert_eq!(title_path(None, None, here, |p| p == Path::new(GAME)).unwrap(), Path::new(GAME));
    }

    fn settings(o: &LaunchOptions, menu: &[(String, String)], dir: Option<&Path>) -> BTreeMap<String, String> {
        resolve_settings(o, menu, |_, _| dir.map(Path::to_path_buf)).unwrap()
    }

    fn options() -> LaunchOptions {
        LaunchOptions::default()
    }

    #[test]
    fn a_plain_start_keeps_the_renderer_defaults_even_with_the_sdk_present() {
        let s = settings(&options(), &[], Some(Path::new("sdk")));
        assert_eq!(s, parse_menu("VICTORY_MENU_DLSS=off\nVICTORY_MENU_FRAMEGEN=0\nVICTORY_MENU_FPS=30")
            .into_iter().collect());
    }

    #[test]
    fn disabled_requests_never_resolve_probe_or_offer_an_sdk() {
        let mut o = options();
        let never = |_: Nvidia, _: Option<&Path>| -> Option<PathBuf> { panic!("unexpected SDK lookup") };
        for modifiers in [
            vec![],
            vec!["VICTORY_DLSS=0", "VICTORY_FRAMEGEN=0"],
            vec!["VICTORY_DLSS=1", "victory_dlss=0", "VICTORY_DLSS_MODE=quality", "VICTORY_DLSS_PRESET=k"],
            vec!["VICTORY_STREAMLINE_DIR=unused", "VICTORY_FRAMEGEN_X=4", "VICTORY_FSR_PATH=1"],
            vec!["VICTORY_DLSS=yes", "VICTORY_FRAMEGEN="],
        ] {
            o.more = modifiers.into_iter().map(str::to_owned).collect();
            resolve_settings(&o, &[], never).unwrap();
        }
        let saved = parse_menu("VICTORY_MENU_DLSS=quality\nVICTORY_MENU_FRAMEGEN=3");
        o.more = vec!["VICTORY_DLSS=0".into(), "VICTORY_FRAMEGEN=0".into()];
        resolve_settings(&o, &saved, never).unwrap();
        o.more.clear();
        o.dlss = Some("off".into());
        resolve_settings(&o, &saved, never).unwrap();
        o.dlss = Some("balanced".into());
        o.more = vec!["VICTORY_DLSS_MODE=bogus".into()];
        assert!(resolve_settings(&o, &[], never).is_err());
    }

    #[test]
    fn only_the_final_requested_directory_is_probed_and_used() {
        let menu = parse_menu("VICTORY_STREAMLINE_DIR=old\nVICTORY_MENU_FRAMEGEN=5");
        let mut o = options();
        o.dlss = Some("quality".into());
        o.framegen = Some(3);
        o.more = vec!["VICTORY_STREAMLINE_DIR=first".into(), "victory_streamline_dir=selected".into()];
        let s = resolve_settings(&o, &menu, |request, named| {
            assert_eq!(request, Nvidia::ALL);
            assert_eq!(named, Some(Path::new("selected")));
            named.map(Path::to_path_buf)
        }).unwrap();
        assert_eq!(s["VICTORY_STREAMLINE_DIR"], "selected");
        assert_eq!(s["VICTORY_FRAMEGEN_X"], "3"); // CLI overrides saved 5.
        o.more.extend(["VICTORY_DLSS=1".into(), "VICTORY_FRAMEGEN=1".into()]);
        let missing = resolve_settings(&o, &menu, |_, named| {
            assert_eq!(named, Some(Path::new("selected")));
            None // offline decline/missing files
        }).unwrap();
        assert!(!missing.contains_key("VICTORY_DLSS") && !missing.contains_key("VICTORY_FRAMEGEN"));
        assert!(!missing.contains_key("VICTORY_TEXTURE_ROOM_PERCENT"));
    }

    #[test]
    fn frame_generation_alone_and_standby_are_distinct_requests() {
        let mut o = options();
        let only_fg = |request: Nvidia, _: Option<&Path>| {
            assert_eq!(request, Nvidia { dlss: false, framegen: true });
            Some(PathBuf::from("sdk"))
        };
        o.framegen = Some(3);
        assert_eq!(resolve_settings(&o, &[], only_fg).unwrap()["VICTORY_FRAMEGEN_X"], "3");
        o.framegen = None;
        let menu = parse_menu("VICTORY_MENU_DLSS=off\nVICTORY_MENU_FRAMEGEN=2");
        assert_eq!(resolve_settings(&o, &menu, only_fg).unwrap()["VICTORY_FRAMEGEN_X"], "2");
        o.more = vec!["VICTORY_FRAMEGEN=1".into(), "VICTORY_FRAMEGEN_X=0".into()];
        let standby = resolve_settings(&o, &[], only_fg).unwrap();
        assert_eq!(standby["VICTORY_FRAMEGEN_X"], "0");
        assert_eq!(standby["VICTORY_TEXTURE_ROOM_PERCENT"], "86");

        o.more = vec!["VICTORY_DLSS=1".into()];
        let raw = resolve_settings(&o, &[], |request, _| {
            assert_eq!(request, Nvidia { dlss: true, framegen: false });
            Some(PathBuf::from("sdk"))
        }).unwrap();
        assert!(!raw.contains_key("VICTORY_FRAMEGEN"));

        o.more.clear();
        o.dlss = Some("quality".into());
        o.no_framegen_ready = true;
        let dlss_only = resolve_settings(&o, &[], |request, _| {
            assert_eq!(request, Nvidia { dlss: true, framegen: false });
            Some(PathBuf::from("sdk"))
        }).unwrap();
        assert!(!dlss_only.contains_key("VICTORY_FRAMEGEN"));
        assert!(!dlss_only.contains_key("VICTORY_TEXTURE_ROOM_PERCENT"));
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
        assert!(Nvidia::ALL.installed(&default) && probe(None, None));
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
    fn dlss_quality_must_be_requested() {
        let dir = Path::new(r"C:\nvidia");
        let mut o = options();
        o.dlss = Some("quality".to_owned());
        let s = settings(&o, &[], Some(dir));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_DLSS"), get("VICTORY_DLSS_MODE")), (Some("1"), Some("quality")));
        assert_eq!(get("VICTORY_STREAMLINE_DIR"), Some(r"C:\nvidia"));
        // frame generation ready, off, with a little memory held back for it
        assert_eq!((get("VICTORY_FRAMEGEN"), get("VICTORY_FRAMEGEN_X")), (Some("1"), Some("0")));
        assert_eq!(get("VICTORY_TEXTURE_ROOM_PERCENT"), Some("86"));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), None);
        assert_eq!((get("VICTORY_MENU_DLSS"), get("VICTORY_MENU_FRAMEGEN")), (Some("quality"), Some("0")));
        assert_eq!(get("VICTORY_MENU_FPS"), Some("30"));
        assert_eq!(get("VICTORY_CARD_BUFFERS_MIN_KB"), None);
        assert_eq!(get("VICTORY_CARD_BUFFERS_MIN_MB"), None);
    }

    #[test]
    fn without_nvidias_files_there_is_no_dlss() {
        let mut o = options();
        o.dlss = Some("quality".to_owned());
        let s = settings(&o, &[], None);
        assert!(!s.contains_key("VICTORY_DLSS") && !s.contains_key("VICTORY_FRAMEGEN"));
        assert!(!s.contains_key("VICTORY_TEXTURE_ROOM_PERCENT"));
        assert_eq!(s.get("VICTORY_MENU_DLSS").map(String::as_str), Some("off"));
    }

    #[test]
    fn saved_graphics_switches_do_not_select_a_resolution_patch() {
        let menu = parse_menu(
            "# Saved by the F1 menu\r\nVICTORY_MENU_FRAMEGEN=6\r\nVICTORY_MENU_CONSOLE=series-x\r\n\
             VICTORY_MENU_RES=1080to1440\r\nVICTORY_MENU_DLSS=performance\r\nVICTORY_MENU_FPS=60\r\n\
             VICTORY_BVH_BUILDER=\r\nVICTORY_AMBIENT=0.5\r\nVICTORY_EARLY_DEPTH=\r\nnot a setting=1\r\n",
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
        assert_eq!((get("VICTORY_AMBIENT"), get("VICTORY_EARLY_DEPTH")), (Some("0.5"), None));
        assert_eq!(get("VICTORY_BVH_BUILDER"), None);
        assert_eq!(get("VICTORY_MENU_FRAMEGEN"), Some("6"));
    }

    #[test]
    fn options_and_set_are_applied() {
        let mut o = options();
        (o.dlss, o.framegen, o.fps) = (Some("off".to_owned()), Some(4), Some(30));
        o.more = vec!["VICTORY_AMBIENT=0".to_owned(), "VICTORY_NEW = 2".to_owned()];
        let old_menu = parse_menu("VICTORY_MENU_DLSS=quality\nVICTORY_MENU_FRAMEGEN=6");
        let s = settings(&o, &old_menu, Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        // explicit off overrides the previous F1 choice; no DLSS, so no frame generation either
        assert_eq!((get("VICTORY_DLSS"), get("VICTORY_FRAMEGEN")), (None, None));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), Some("33333"));
        assert_eq!((get("VICTORY_AMBIENT"), get("VICTORY_NEW")), (Some("0"), Some("2")));
    }

    #[test]
    fn ray_tracing_is_opt_in_and_water_uses_the_engine_default() {
        let mut o = options();
        let value = |s: &BTreeMap<String, String>| s.get("VICTORY_BVH_BUILDER").cloned();
        let defaults = settings(&o, &[], None);
        assert_eq!(value(&defaults), None);
        assert_eq!(defaults.get("VICTORY_WATER_LIGHT"), None);
        let enabled = parse_menu("VICTORY_BVH_BUILDER=1\r\n");
        assert_eq!(value(&settings(&o, &enabled, None)).as_deref(), Some("1"));
        o.more = vec!["VICTORY_BVH_BUILDER=0".to_owned()];
        assert_eq!(value(&settings(&o, &enabled, None)).as_deref(), Some("0"));
        o.more = vec!["VICTORY_BVH_BUILDER=1".to_owned()];
        assert_eq!(value(&settings(&o, &[], None)).as_deref(), Some("1"));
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
        ] {
            let play = Cli::try_parse_from(["victory", "play", "my game.exe"].into_iter().chain(flags.iter().copied())).unwrap();
            let run = Cli::try_parse_from(["victory", "run", "my game.exe", "--execute", "--console", "series-s"].into_iter().chain(flags.iter().copied())).unwrap();
            let Command::Play(play) = play.command else { panic!("expected play") };
            let Command::Run { execute: true, engine_defaults: false, graphics, .. } = run.command else { panic!("expected normal run") };
            assert_eq!(play.graphics, graphics);
            assert_eq!(settings(&play.graphics, &menu, Some(Path::new("sdk"))), settings(&graphics, &menu, Some(Path::new("sdk"))));
        }
        assert!(Cli::try_parse_from(["victory", "run", "game.exe", "--engine-defaults"]).is_err());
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
