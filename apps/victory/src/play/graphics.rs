//! Three separate decisions: the player's preference (also what F1 edits),
//! which Streamline plugins could run on this adapter, and what the renderer
//! may try this launch. Failure of one plugin doesn't change the other choice.
use super::{DLSS_MODES, LaunchOptions};
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use victory_hle::streamline::{Mode, plan};

#[cfg(test)]
mod tests;

type Settings = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Nvidia {
    pub dlss: bool,
    pub framegen: bool,
}

impl Nvidia {
    pub const ALL: Self = Self {
        dlss: true,
        framegen: true,
    };

    pub fn any(self) -> bool {
        self.dlss || self.framegen
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            dlss: self.dlss && other.dlss,
            framegen: self.framegen && other.framegen,
        }
    }

    pub fn missing(self, installed: Self) -> Self {
        Self {
            dlss: self.dlss && !installed.dlss,
            framegen: self.framegen && !installed.framegen,
        }
    }

    /// Don't even stat a file for an unrequested plugin.
    pub fn installed_in(self, dir: &Path) -> Self {
        let has = |files: &[&str]| files.iter().all(|name| dir.join(name).is_file());
        if !self.any() || !has(&["sl.interposer.dll", "sl.common.dll"]) {
            return Self::default();
        }
        Self {
            dlss: self.dlss && has(&["sl.dlss.dll", "nvngx_dlss.dll"]),
            framegen: self.framegen
                && has(&[
                    "sl.dlss_g.dll",
                    "sl.reflex.dll",
                    "sl.pcl.dll",
                    "nvngx_dlssg.dll",
                ]),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Backend {
    Auto,
    Dlss,
    Fsr,
    Off,
}

impl Backend {
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "auto" => Self::Auto,
            "dlss" => Self::Dlss,
            "fsr" => Self::Fsr,
            "off" => Self::Off,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Dlss => "dlss",
            Self::Fsr => "fsr",
            Self::Off => "off",
        }
    }
}

// Explicit backend and quality in one layer (e.g. --upscaler fsr --dlss
// balanced). Without a new backend, an old DLSS choice is still meaningful.
fn upscaler(provider: Option<&str>, legacy: Option<&str>) -> Option<Backend> {
    provider.and_then(Backend::parse).or_else(|| match legacy {
        Some("off") => Some(Backend::Off),
        Some(mode) if DLSS_MODES.contains(&mode) => Some(Backend::Dlss),
        _ => None,
    })
}

#[derive(Clone, Copy)]
struct Route {
    preference: Backend,
    nvidia: bool,
    amd_override: Option<bool>,
}

impl Route {
    fn new(preference: Backend, raw_nv: Option<&String>, raw_amd: Option<&String>) -> Self {
        // A hand-picked AMD engine flag, like --upscaler/--fg-type fsr,
        // must not cause an automatic NVIDIA probe for the same feature.
        let amd_override = raw_amd.map(|v| v == "1");
        let nvidia = raw_nv.map_or(
            matches!(preference, Backend::Auto | Backend::Dlss) && amd_override != Some(true),
            |v| v == "1",
        );
        Self {
            preference,
            nvidia,
            amd_override,
        }
    }

    fn allow_amd(self, nv_installed: bool) -> bool {
        self.amd_override.unwrap_or(match self.preference {
            Backend::Off => false,
            Backend::Fsr | Backend::Auto => true,
            Backend::Dlss => self.nvidia && !nv_installed,
        })
    }
}

fn set_enabled(s: &mut Settings, key: &str, enabled: bool) {
    if enabled {
        s.insert(key.to_owned(), "1".into());
    } else if s.get(key).is_some_and(|v| v == "1") {
        s.remove(key);
    }
}

struct Preferences {
    sr_type: Backend,
    quality: Mode,
    fg_type: Backend,
    times: u32,
}

/// Merge F1, CLI and --set without inspecting a GPU or any SDK files.
fn preferences(o: &LaunchOptions, menu: &[(String, String)]) -> Result<(Preferences, Settings)> {
    let saved = |k: &str| {
        menu.iter()
            .rev()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    };
    let mut overrides = Settings::new();
    for assignment in &o.more {
        let (k, v) = assignment
            .split_once('=')
            .context("--set 需要 NAME=VALUE")?;
        anyhow::ensure!(!k.trim().is_empty(), "--set 缺少变量名");
        overrides.insert(k.trim().to_ascii_uppercase(), v.trim().to_owned());
    }
    let set = |key: &str| overrides.get(key).map(String::as_str);
    let set_up = upscaler(set("VICTORY_MENU_UPSCALER"), set("VICTORY_MENU_DLSS"));
    let cli_up = upscaler(o.upscaler.as_deref(), o.dlss.as_deref());
    let sr_type = set_up
        .or(cli_up)
        .or_else(|| upscaler(saved("VICTORY_MENU_UPSCALER"), saved("VICTORY_MENU_DLSS")))
        .unwrap_or(Backend::Auto);
    let quality = set("VICTORY_MENU_DLSS")
        .or(o.dlss.as_deref())
        .or_else(|| saved("VICTORY_MENU_DLSS"))
        .filter(|v| DLSS_MODES.contains(v))
        .and_then(Mode::from_name)
        .unwrap_or(Mode::Quality);
    let fg_type = set("VICTORY_MENU_FG_TYPE")
        .or(o.fg_type.as_deref())
        .or_else(|| saved("VICTORY_MENU_FG_TYPE"))
        .and_then(Backend::parse)
        .filter(|v| *v != Backend::Off)
        .unwrap_or(Backend::Auto);

    // Old --dlss off also cancelled a high-level framegen multiplier (even a
    // saved one); new --upscaler off disables SR only. A saved legacy off
    // never cancels independently selected FG. --set still takes precedence.
    let legacy_off = if set_up.is_some() {
        set("VICTORY_MENU_DLSS") == Some("off") && set("VICTORY_MENU_UPSCALER").is_none()
    } else {
        o.dlss.as_deref() == Some("off") && o.upscaler.is_none()
    };
    let menu_times = |v: &str| {
        v.parse::<u32>()
            .ok()
            .filter(|n| *n <= 6)
            .map(|n| if n == 1 { 2 } else { n })
    };
    let times = set("VICTORY_MENU_FRAMEGEN")
        .and_then(menu_times)
        .or(if legacy_off { Some(0) } else { o.framegen })
        .or_else(|| saved("VICTORY_MENU_FRAMEGEN").and_then(menu_times))
        .unwrap_or(0);

    // Normal launch profile, independent of title scene, console model and
    // SR/FG backend. Apply BEFORE F1 (including an empty saved OFF) and --set.
    // Engine-only diagnostic launches intentionally bypass this layer.
    let mut s: Settings = [
        "VICTORY_BVH_JOINED_ARENA",
        "VICTORY_BVH_CPU_IMAGE",
        "VICTORY_STREAM_SEND",
        "VICTORY_COMPARE_OWN_EXECUTE",
    ]
    .into_iter()
    .map(|key| (key.to_owned(), "1".to_owned()))
    .collect();
    // BVH is opt-in. Supply the estimates only on the non-BVH route;
    // saved and explicit values (including a saved empty OFF) still override.
    if set("VICTORY_BVH_BUILDER").or_else(|| saved("VICTORY_BVH_BUILDER")) != Some("1") {
        s.insert("VICTORY_AMBIENT".into(), "0.8".into());
        s.insert("VICTORY_AMBIENT_SPECULAR".into(), "1".into());
    }
    for (k, v) in menu.iter().filter(|(k, _)| !k.starts_with("VICTORY_MENU_")) {
        if v.is_empty() {
            s.remove(k);
        } else {
            s.insert(k.clone(), v.clone());
        }
    }
    // Raw switches from hand-edited files are older than this launch's
    // feature choices. Reapply explicit --set last, including raw disables.
    if set_up.or(cli_up).is_some() {
        for k in ["VICTORY_DLSS", "VICTORY_PC_FSR", "VICTORY_DLSS_MODE"] {
            s.remove(k);
        }
    }
    if legacy_off
        || o.framegen.is_some()
        || o.fg_type.is_some()
        || set("VICTORY_MENU_FRAMEGEN").is_some()
        || set("VICTORY_MENU_FG_TYPE").is_some()
    {
        for k in [
            "VICTORY_FRAMEGEN",
            "VICTORY_FSR_FRAMEGEN",
            "VICTORY_FRAMEGEN_X",
        ] {
            s.remove(k);
        }
    }
    let fps = set("VICTORY_MENU_FPS")
        .or_else(|| saved("VICTORY_MENU_FPS"))
        .and_then(|f| f.parse::<u32>().ok())
        .filter(|f| (1..=1000).contains(f))
        .or(o.fps);
    s.extend(overrides);
    // Drop retired renderer switches from both legacy profiles and --set.
    // Other raw settings still pass through.
    s.retain(|key, _| {
        !matches!(
            key.as_str(),
            "VICTORY_WATER_LIGHT"
                | "VICTORY_AMBIENT_AIR"
                | "VICTORY_AMBIENT_ONCE"
                | "VICTORY_AMBIENT_SHADE"
                | "VICTORY_ACTIVATE_RAYS"
                | "VICTORY_RT_RESOLVE"
                | "VICTORY_EARLY_DEPTH"
                | "VICTORY_WC_NO_BACK"
                | "VICTORY_SOFT_VIEWS"
                | "VICTORY_TEXTURE_NO_WAIT"
                | "VICTORY_CARD_STEPS"
                | "VICTORY_PORT_CONSTANTS"
                | "VICTORY_RELAY"
                | "VICTORY_INDIRECT_BATCH"
                | "VICTORY_LEAVE_OUT"
        )
    });
    if let Some(fps) = fps {
        s.entry("VICTORY_FRAME_INTERVAL_US".to_owned())
            .or_insert_with(|| (1_000_000.0 / f64::from(fps)).round().to_string());
    }
    s.insert("VICTORY_MENU_FPS".into(), fps.unwrap_or(30).to_string());
    Ok((
        Preferences {
            sr_type,
            quality,
            fg_type,
            times,
        },
        s,
    ))
}

pub(super) fn resolve_settings(
    o: &LaunchOptions,
    menu: &[(String, String)],
    adapter: impl FnOnce() -> Nvidia,
    locate: impl FnOnce(Nvidia, Option<&Path>) -> Option<(PathBuf, Nvidia)>,
) -> Result<Settings> {
    let (
        Preferences {
            sr_type,
            quality,
            fg_type,
            times,
        },
        mut s,
    ) = preferences(o, menu)?;
    let sr = Route::new(sr_type, s.get("VICTORY_DLSS"), s.get("VICTORY_PC_FSR"));
    let fg = Route::new(
        if times == 0 { Backend::Off } else { fg_type },
        s.get("VICTORY_FRAMEGEN"),
        s.get("VICTORY_FSR_FRAMEGEN"),
    );
    // A raw --set X=0 can still request explicit standby, but never load
    // AMD's FG DLL for it. X alone is only a modifier, not an enable.
    let x = s.get("VICTORY_FRAMEGEN_X").map_or(times.max(2), |v| {
        v.parse::<u32>()
            .map_or(2, |n| if n == 0 { 0 } else { n.clamp(2, 6) })
    });
    // Streamline presents DLSS-G frames on the ordered submission thread.
    // Supply ASYNC_SUBMIT only when needed; never override an explicit no.
    let allow_line = s.get("VICTORY_THIN").is_some_and(|v| v == "1")
        || s.get("VICTORY_ASYNC_SUBMIT").is_none_or(|v| v == "1");
    let wanted = Nvidia {
        dlss: sr.nvidia,
        framegen: fg.nvidia && allow_line,
    };
    let eligible = if wanted.any() && s.get("VICTORY_D3D12_WARP").is_none_or(|v| v == "0") {
        wanted.intersect(adapter())
    } else {
        Nvidia::default()
    };

    if eligible.any()
        && let Some(p) = s.get("VICTORY_DLSS_PRESET")
    {
        anyhow::ensure!(plan::preset(p).is_some(), "无效的 VICTORY_DLSS_PRESET：{p}");
    }
    // The render scale is shared by DLSS and PC FSR. Ignore stale SDK-only
    // settings when neither SR nor DLSS-G will consume them (old --dlss off).
    let mode = if eligible.any() || sr.allow_amd(false) {
        let name = s
            .get("VICTORY_DLSS_MODE")
            .map(String::as_str)
            .unwrap_or(quality.name());
        Some(Mode::from_name(name).with_context(|| format!("无效的 VICTORY_DLSS_MODE：{name}"))?)
    } else {
        None
    };
    let mut nv = Nvidia::default();
    if eligible.any()
        && let Some((dir, found)) = locate(eligible, s.get("VICTORY_STREAMLINE_DIR").map(Path::new))
    {
        nv = found.intersect(eligible);
        if nv.any() {
            s.insert(
                "VICTORY_STREAMLINE_DIR".into(),
                dir.to_string_lossy().into_owned(),
            );
        }
    }
    let amd_sr = sr.allow_amd(nv.dlss);
    let amd_fg = allow_line && x != 0 && fg.allow_amd(nv.framegen);
    set_enabled(&mut s, "VICTORY_DLSS", nv.dlss);
    set_enabled(&mut s, "VICTORY_PC_FSR", amd_sr);
    set_enabled(&mut s, "VICTORY_FRAMEGEN", nv.framegen);
    set_enabled(&mut s, "VICTORY_FSR_FRAMEGEN", amd_fg);
    if (nv.dlss || amd_sr)
        && let Some(mode) = mode
    {
        s.insert("VICTORY_DLSS_MODE".into(), mode.name().into());
    }
    if nv.framegen || amd_fg {
        s.insert(
            "VICTORY_FRAMEGEN_X".into(),
            if nv.framegen { x } else { 2 }.to_string(),
        );
        // Both interpolation backends consume ordered depth/motion submissions.
        if s.get("VICTORY_THIN").is_none_or(|v| v != "1") {
            s.entry("VICTORY_ASYNC_SUBMIT".into()).or_insert_with(|| "1".into());
        }
        if nv.framegen {
            s.entry("VICTORY_TEXTURE_ROOM_PERCENT".into())
                .or_insert_with(|| (if x == 0 { "86" } else { "80" }).into());
        }
    }
    // Only present the preferences to the menu, not a forced vendor, a
    // failed download, the effective AMD 2x clamp, or a runtime fallback.
    s.insert("VICTORY_MENU_UPSCALER".into(), sr_type.name().into());
    s.insert("VICTORY_MENU_DLSS".into(), quality.name().into());
    s.insert("VICTORY_MENU_FG_TYPE".into(), fg_type.name().into());
    s.insert("VICTORY_MENU_FRAMEGEN".into(), times.to_string());
    Ok(s)
}
