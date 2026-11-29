//! `victory play`, and `victory` started with no command at all (a double
//! click): the title with the settings this fork plays with, so that the
//! program alone, put beside the title's `game_scarlett_master.exe`, is all
//! there is to start. The title always runs with the Series S profile.
//!
//! Nothing is written beside the program or into the title's folder: the
//! settings the F1 menu saves (`victory-settings.txt`), the logs and NVIDIA's
//! files are kept under `%LOCALAPPDATA%\victory`, where the caches and the
//! saves already are.
//!
//! NVIDIA's DLSS and frame generation files are NVIDIA's and are not part of
//! this program. Where they are missing, the first start asks once whether to
//! fetch them from NVIDIA's own GitHub (`victory get-dlss` does it later);
//! without them the title runs with its own upscaling.

use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The title's executable, looked for beside this program.
const GAME: &str = "game_scarlett_master.exe";

/// `scripts\get-nvidia-sdks.ps1`, run by Windows PowerShell.
const FETCH: &str = include_str!("../../../scripts/get-nvidia-sdks.ps1");

/// The settings the title is started with.
const SETTINGS: &[(&str, &str)] = &[
    // Submission and copy machinery
    ("VICTORY_THIN", "1"),
    ("VICTORY_JOIN_PARTS", "8"),
    ("VICTORY_RELAY", "2"),
    ("VICTORY_RELAY_COPY", "1"),
    ("VICTORY_WIDE_BACK", "1"),
    ("VICTORY_CARD_REHASH_RUNS", "1"),
    ("VICTORY_JOIN_COPIES", "1"),
    ("VICTORY_CARD_STEPS", "2"),
    ("VICTORY_CARD_AWAKE", "1"),
    ("VICTORY_INDIRECT_WINDOW", "1"),
    ("VICTORY_INDIRECT_BATCH", "2"),
    ("VICTORY_UPLOAD_AHEAD", "1"),
    ("VICTORY_SHOW_AFTER", "1"),
    ("VICTORY_MAP_THREADS", "1"),
    // Shader writes into big write-combined copies stay on the card
    ("VICTORY_WC_NO_BACK", "1"),
    ("VICTORY_WC_NO_BACK_MIN_KB", "1024"),
    // The title's page-mapping copies kept without Windows views
    ("VICTORY_SOFT_VIEWS", "copies"),
    // Textures
    ("VICTORY_TEXTURE_POOL", "1"),
    ("VICTORY_RIPE_BLOCKS", "0"),
    ("VICTORY_TEXTURE_NO_WAIT", "1"),
    ("VICTORY_TEXTURE_CATCHUP", "0"),
    ("VICTORY_TEXTURE_STAGE_MS", "16"),
    ("VICTORY_LEVELS_ON_DEMAND", "0"),
    ("VICTORY_PRELUDE_UPLOADS", "1"),
    ("VICTORY_SHOW_NEW_LATER", "1"),
    ("VICTORY_POOL_SMALL", "0"),
    ("VICTORY_TABLED_REREAD", "1"),
    ("VICTORY_QUEUE_HOST_TEXTURES", "0"),
    // Descriptor heaps' records
    ("VICTORY_HEAP_SYNC_FIRST", "1"),
    ("VICTORY_SYNC_IN_PLACE", "1"),
    ("VICTORY_SPANS_QUICK", "1"),
    ("VICTORY_SYNC_FINE", "1"),
    ("VICTORY_HEAP_SYNC_AT_SUBMIT", "1"),
    // Keep the title's ray tracing opt-in on the compatibility entry. The
    // low-memory route still fails with a real builder even after the slot fix.
    // Enable it in F1 or with `play --set VICTORY_BVH_BUILDER=1` to retest.
    // A draw that finds no free dynamic descriptor slot waits for the next landing without the
    // submission lock (host.rs `wait_for_slots`). With ray tracing on, at 9,000 to 12,000 draws a
    // frame, the submitting thread stood about 48 ms a frame at that lock; about 13 ms with it off.
    ("VICTORY_DYNAMIC_WAIT", "1"),
    // The water's tiled light runs (it is left out on 32-lane hosts otherwise, make.rs).
    ("VICTORY_WATER_LIGHT", "1"),
    // Texture pieces are placed as before (first block that fits), not fullest block first: that
    // would change how often an empty block is given back to the card, which has not been counted
    // yet. The gate (no new block past the line) is on either way.
    ("VICTORY_POOL_FULLEST", "0"),
    // Light without the title's ray tracing
    ("VICTORY_AMBIENT", "0.8"),
    ("VICTORY_AMBIENT_AIR", "1.5"),
    ("VICTORY_AMBIENT_SPECULAR", "1"),
    // Pixel programs keep the console's early depth test
    ("VICTORY_EARLY_DEPTH", "1"),
    // Left out: the decal heap's defragmentation and the heat-haze pass
    ("VICTORY_LEAVE_OUT", "02384a60fda6f2d0,731a39171b568298"),
    // Pipelines the title makes are written down, for `victory warm`
    ("VICTORY_PIPELINE_BOOK", "1"),
];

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
    /// The title's executable. Without it, use VICTORY_GAME_DIR if set,
    /// otherwise look beside the launcher and in the current folder.
    pub(crate) exe: Option<PathBuf>,
    /// Compatibility flag; Series S is the only supported profile.
    #[arg(long = "series-s")]
    _series_s: bool,
    #[command(flatten)]
    pub(crate) graphics: LaunchOptions,
}

/// One graphics profile for all normal ways of starting the game.
#[derive(clap::Args, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LaunchOptions {
    /// DLSS in place of the title's upscaling (needs NVIDIA's files; default: quality).
    #[arg(long, value_parser = DLSS_MODES)]
    dlss: Option<String>,
    /// DLSS frame generation on from the start: frames shown for each one
    /// rendered, 2 to 6. Without it, it is ready and the F1 menu switches it.
    #[arg(long, value_parser = clap::value_parser!(u32).range(2..=6))]
    framegen: Option<u32>,
    /// Frame generation not made ready at the start.
    #[arg(long)]
    no_framegen_ready: bool,
    /// Frames a second at most (30: the title's own rate; default: no cap).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1000))]
    fps: Option<u32>,
    /// Add or override a switch, as often as needed: `--set VICTORY_X=1`.
    #[arg(long = "set", value_name = "NAME=VALUE")]
    more: Vec<String>,
}

/// `%LOCALAPPDATA%\victory`.
fn home() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").context("no %LOCALAPPDATA% to keep settings and logs in")?;
    Ok(PathBuf::from(base).join("victory"))
}

/// Where `victory get-dlss` puts NVIDIA's files.
fn nvidia_home() -> Result<PathBuf> {
    Ok(home()?.join("nvidia-sdk"))
}

fn has_streamline(dir: &Path) -> bool {
    dir.join("sl.interposer.dll").is_file()
}

/// The folder with NVIDIA's files: the one `VICTORY_STREAMLINE_DIR` names,
/// where `get-dlss` puts them, or beside this program (a repository's
/// `nvidia-sdk`, or the files themselves).
fn streamline_dir(here: &Path) -> Option<PathBuf> {
    let named = std::env::var_os("VICTORY_STREAMLINE_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
    let ours = nvidia_home().ok().map(|d| d.join("Streamline").join("bin").join("x64"));
    let beside = [here.join("nvidia-sdk").join("Streamline").join("bin").join("x64"), here.to_path_buf()];
    named.into_iter().chain(ours).chain(beside).find(|d| has_streamline(d))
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

/// The settings of a start: the options, what the menu saved over them
/// (`menu`), `--set` over both. Only current menu choices are applied, so
/// older saved console and resolution selections are ignored.
/// `streamline`: the folder with NVIDIA's files, if there is one.
fn dlss_mode<'a>(o: &'a LaunchOptions, menu: &'a [(String, String)]) -> &'a str {
    menu.iter().rev().find(|(name, _)| name == "VICTORY_MENU_DLSS")
        .map(|(_, value)| value.as_str()).filter(|d| DLSS_MODES.contains(d))
        .or(o.dlss.as_deref()).unwrap_or("quality")
}

fn settings(o: &LaunchOptions, menu: &[(String, String)], streamline: Option<&Path>) -> BTreeMap<String, String> {
    let saved = |k: &str| menu.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let dlss = dlss_mode(o, menu);
    // 0: off; 2 to 6: that many frames shown for each one rendered (1, from an older file: 2).
    let (mut framegen, mut times) = (o.framegen.is_some(), o.framegen.unwrap_or(2));
    if let Some(saved) = saved("VICTORY_MENU_FRAMEGEN") {
        let n = saved.parse::<u32>().ok().filter(|n| (1..=6).contains(n));
        framegen = n.is_some();
        if let Some(n) = n.filter(|n| *n >= 2) {
            times = n;
        }
    }
    let fps = saved("VICTORY_MENU_FPS")
        .and_then(|f| f.parse::<u32>().ok())
        .filter(|f| (1..=1000).contains(f))
        .or(o.fps).unwrap_or(1000);

    let mut s: BTreeMap<String, String> = SETTINGS.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
    let (mut dlss_on, mut framegen_x) = (false, None);
    if dlss != "off"
        && let Some(dir) = streamline
    {
        dlss_on = true;
        set("VICTORY_DLSS", "1");
        set("VICTORY_DLSS_MODE", dlss);
        set("VICTORY_STREAMLINE_DIR", &dir.to_string_lossy());
        if framegen {
            framegen_x = Some(times);
        } else if !o.no_framegen_ready {
            framegen_x = Some(0); // ready, off
        }
        if let Some(x) = framegen_x {
            set("VICTORY_FRAMEGEN", "1");
            set("VICTORY_FRAMEGEN_X", &x.to_string());
            // Frame generation takes 1.5 to 2 GB of the card's memory, which the layer
            // otherwise fills with textures: on from the start it is left a fifth of the
            // budget; ready but off, a little less is held back.
            set("VICTORY_TEXTURE_ROOM_PERCENT", if framegen { "80" } else { "86" });
        }
    }
    set("VICTORY_FRAME_INTERVAL_US", &(1_000_000.0 / f64::from(fps)).round().to_string());
    for (k, v) in menu.iter().filter(|(k, _)| !k.starts_with("VICTORY_MENU_")) {
        if v.is_empty() {
            s.remove(k);
        } else {
            s.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in o.more.iter().filter_map(|m| m.split_once('=')) {
        s.insert(k.trim().to_owned(), v.trim().to_owned());
    }
    // For the menu: what it shows as the current choices.
    let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
    set("VICTORY_MENU_DLSS", if dlss_on { dlss } else { "off" });
    set("VICTORY_MENU_FRAMEGEN", &framegen_x.unwrap_or(0).to_string());
    set("VICTORY_MENU_FPS", &fps.to_string());
    s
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
    std::fs::create_dir_all(logs).with_context(|| format!("creating {}", logs.display()))?;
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

/// Runs the fetcher: NVIDIA's files from NVIDIA's GitHub into `to`.
fn fetch(to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    let script = to.join("get-nvidia-sdks.ps1");
    std::fs::write(&script, FETCH).with_context(|| format!("writing {}", script.display()))?;
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg("-To")
        .arg(to)
        .status()
        .context("starting Windows PowerShell")?;
    let _ = std::fs::remove_file(&script);
    anyhow::ensure!(
        status.success() && has_streamline(&to.join("Streamline").join("bin").join("x64")),
        "NVIDIA's files did not arrive (see above); the title runs without DLSS and frame generation"
    );
    Ok(())
}

/// `victory get-dlss`.
pub(crate) fn get_dlss() -> Result<()> {
    let to = nvidia_home()?;
    let _ = std::fs::remove_file(to.join("declined"));
    fetch(&to)
}

/// Asks once, at a start without NVIDIA's files, whether to fetch them.
fn offer_dlss() {
    let Ok(to) = nvidia_home() else { return };
    let declined = to.join("declined");
    if declined.exists() || !std::io::stdin().is_terminal() {
        println!("No NVIDIA files: running without DLSS and frame generation (`victory get-dlss` fetches them).");
        return;
    }
    println!("NVIDIA's DLSS and frame generation files are not on this PC yet. They are NVIDIA's own,");
    println!("under NVIDIA's licences, and come from github.com/NVIDIA-RTX/Streamline (about 70 MB, once).");
    print!("Download them now? [Y/n] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    if answer.trim().to_ascii_lowercase().starts_with('n') {
        let _ = std::fs::create_dir_all(&to);
        let _ = std::fs::write(&declined, "asked once; `victory get-dlss` fetches them\r\n");
        println!("Not downloaded. `victory get-dlss` does it later; the title runs with its own upscaling.");
    } else if let Err(e) = fetch(&to) {
        println!("{e:#}");
    }
}

/// One resolver for explicit play, double-clicking the EXE, and the CMD
/// wrapper. A bad explicit path must not silently start another title.
fn title_path(explicit: Option<&Path>, game_dir: Option<&Path>, here: &Path, exists: impl Fn(&Path) -> bool) -> Result<PathBuf> {
    let selected = explicit.map(Path::to_path_buf).or_else(|| game_dir.filter(|p| !p.as_os_str().is_empty()).map(|p| p.join(GAME)));
    if let Some(exe) = selected {
        anyhow::ensure!(exists(&exe), "no {}", exe.display());
        return Ok(exe);
    }
    [here.join(GAME), PathBuf::from(GAME)].into_iter().find(|p| exists(p)).with_context(|| {
        format!("no {GAME} beside the launcher or in the current folder; set VICTORY_GAME_DIR to your own dump folder or use `victory play <path to {GAME}>`")
    })
}

/// Returns the title's path, puts the settings into the environment and names
/// the log file (`VICTORY_LOG_FILE`). Called first thing, before any thread of
/// ours is started and before logging is set up.
pub(crate) fn prepare(explicit: Option<&Path>, o: &LaunchOptions, auto_restart: bool) -> Result<PathBuf> {
    let program = std::env::current_exe().context("this program's own path")?;
    let here = program.parent().map(Path::to_path_buf).unwrap_or_default();
    let game_dir = std::env::var_os("VICTORY_GAME_DIR").map(PathBuf::from);
    let exe = title_path(explicit, game_dir.as_deref(), &here, Path::is_file)?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    // (Windows' own long form `\\?\C:\...` back to the plain one.)
    let exe = PathBuf::from(exe.to_string_lossy().trim_start_matches(r"\\?\").to_owned());

    let home = home()?;
    std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
    let menu_file = home.join("victory-settings.txt");
    let menu = parse_menu(&std::fs::read_to_string(&menu_file).unwrap_or_default());
    if dlss_mode(o, &menu) != "off" && streamline_dir(&here).is_none() {
        offer_dlss();
    }
    let streamline = streamline_dir(&here);
    let mut s = settings(o, &menu, streamline.as_deref());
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
    std::fs::write(&log, format!("# console=series-s build=release switches: {}\n", line.join(" ")))
        .with_context(|| format!("writing {}", log.display()))?;
    println!("Log: {}", log.display());
    s.insert("VICTORY_LOG_FILE".to_owned(), log.to_string_lossy().into_owned());

    let leftover: Vec<String> = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| k.starts_with("VICTORY_") && !KEPT.contains(&k.as_str()))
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
    Ok(exe)
}

/// After a start that went wrong in a window of its own (a double click):
/// the text stays until a key is pressed.
pub(crate) fn hold_window() {
    if std::io::stdin().is_terminal() {
        print!("Press Enter to close this window.");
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

    fn options() -> LaunchOptions {
        LaunchOptions::default()
    }

    #[test]
    fn a_plain_start_is_the_launchers() {
        let dir = Path::new(r"C:\nvidia");
        let s = settings(&options(), &[], Some(dir));
        for (k, v) in SETTINGS {
            assert_eq!(s.get(*k).map(String::as_str), Some(*v), "{k}");
        }
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_DLSS"), get("VICTORY_DLSS_MODE")), (Some("1"), Some("quality")));
        assert_eq!(get("VICTORY_STREAMLINE_DIR"), Some(r"C:\nvidia"));
        // frame generation ready, off, with a little memory held back for it
        assert_eq!((get("VICTORY_FRAMEGEN"), get("VICTORY_FRAMEGEN_X")), (Some("1"), Some("0")));
        assert_eq!(get("VICTORY_TEXTURE_ROOM_PERCENT"), Some("86"));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), Some("1000"));
        assert_eq!((get("VICTORY_MENU_DLSS"), get("VICTORY_MENU_FRAMEGEN")), (Some("quality"), Some("0")));
        assert_eq!(get("VICTORY_MENU_FPS"), Some("1000"));
        assert_eq!(get("VICTORY_CARD_BUFFERS_MIN_KB"), None);
        assert_eq!(get("VICTORY_CARD_BUFFERS_MIN_MB"), None);
    }

    #[test]
    fn without_nvidias_files_there_is_no_dlss() {
        let s = settings(&options(), &[], None);
        assert!(!s.contains_key("VICTORY_DLSS") && !s.contains_key("VICTORY_FRAMEGEN"));
        assert!(!s.contains_key("VICTORY_TEXTURE_ROOM_PERCENT"));
        assert_eq!(s.get("VICTORY_MENU_DLSS").map(String::as_str), Some("off"));
    }

    #[test]
    fn what_the_menu_saved_goes_over_the_options_except_series_x_choices() {
        let menu = parse_menu(
            "# Saved by the F1 menu\r\nVICTORY_MENU_FRAMEGEN=6\r\nVICTORY_MENU_CONSOLE=series-x\r\n\
             VICTORY_MENU_RES=1080to1440\r\nVICTORY_MENU_DLSS=performance\r\nVICTORY_MENU_FPS=60\r\n\
             VICTORY_BVH_BUILDER=\r\nVICTORY_AMBIENT=0.5\r\nVICTORY_EARLY_DEPTH=\r\nnot a setting=1\r\n",
        );
        let s = settings(&options(), &menu, Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        // The fixed Series S launch must not forward any Series X choices.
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
        let s = settings(&o, &[], Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        // no DLSS, so no frame generation either
        assert_eq!((get("VICTORY_DLSS"), get("VICTORY_FRAMEGEN")), (None, None));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), Some("33333"));
        assert_eq!((get("VICTORY_AMBIENT"), get("VICTORY_NEW")), (Some("0"), Some("2")));
    }

    #[test]
    fn ray_tracing_is_opt_in_without_disabling_water_lighting() {
        let mut o = options();
        let value = |s: &BTreeMap<String, String>| s.get("VICTORY_BVH_BUILDER").cloned();
        let defaults = settings(&o, &[], None);
        assert_eq!(value(&defaults), None);
        assert_eq!(defaults.get("VICTORY_WATER_LIGHT").map(String::as_str), Some("1"));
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
    fn stamps_are_dates() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(1_795_753_200), "20261127-042000");
        assert_eq!(stamp(951_782_400), "20000229-000000");
    }
}
