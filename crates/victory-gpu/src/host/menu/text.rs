//! Display strings only: persisted keys and choice tokens never depend on language.

pub(super) const LANGUAGE_KEY: &str = "VICTORY_F1_LANGUAGE";
pub(super) const UPSCALER: &str = "VICTORY_MENU_UPSCALER";
pub(super) const QUALITY: &str = "VICTORY_MENU_DLSS"; // Existing file token, now shared by both upscalers.
pub(super) const FG_TYPE: &str = "VICTORY_MENU_FG_TYPE";
pub(super) const FG_TIMES: &str = "VICTORY_MENU_FRAMEGEN";

#[derive(Clone, Copy)]
pub(super) enum Language {
    Chinese,
    English,
}

impl Language {
    pub(super) fn parse(value: &str) -> Self {
        if value.eq_ignore_ascii_case("en") {
            Self::English
        } else {
            Self::Chinese
        }
    }

    pub(super) fn token(self) -> &'static str {
        match self {
            Self::Chinese => "zh-CN",
            Self::English => "en",
        }
    }

    pub(super) fn show(self, text: Text) -> &'static str {
        match self {
            Self::Chinese => text.zh,
            Self::English => text.en,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Text {
    en: &'static str,
    zh: &'static str,
}

pub(super) const fn t(en: &'static str, zh: &'static str) -> Text {
    Text { en, zh }
}
const fn same(s: &'static str) -> Text {
    t(s, s)
}

pub(super) struct Item {
    pub(super) var: &'static str,
    pub(super) label: Text,
    pub(super) values: &'static [(&'static str, Text)],
    pub(super) live: bool,
}

const UNSET_ON: &[(&str, Text)] = &[("", t("OFF", "关")), ("1", t("ON", "开"))];

/// Fixed configuration tokens and their display names (never serialize the labels).
#[rustfmt::skip]
pub(super) const ITEMS: &[Item] = &[
    // Keep language first: this is also the row used to select the catalog.
    Item { var: LANGUAGE_KEY, label: t("Language / 语言", "语言 / Language"), values: &[("zh-CN", same("简体中文")), ("en", same("English"))], live: true },
    // The launcher's own choices.
    Item { var: "VICTORY_MENU_CONSOLE", label: t("CONSOLE PROFILE", "主机档位"), values: &[("series-s", t("SERIES S", "Series S")), ("series-x", t("SERIES X", "Series X"))], live: false },
    Item { var: UPSCALER, label: t("UPSCALER BACKEND (RESTART)", "超分后端（需重启）"), values: &[("auto", t("AUTO", "自动")), ("dlss", same("DLSS")), ("fsr", same("FSR")), ("off", t("OFF", "关"))], live: false },
    Item { var: QUALITY, label: t("UPSCALE QUALITY / MODE", "超分质量 / 模式"), values: &[("quality", t("QUALITY", "质量")), ("balanced", t("BALANCED", "均衡")), ("performance", t("PERFORMANCE", "性能")), ("dlaa", t("NATIVE AA", "原生抗锯齿"))], live: false },
    Item { var: FG_TYPE, label: t("FRAME GEN BACKEND (RESTART)", "帧生成后端（需重启）"), values: &[("auto", t("AUTO", "自动")), ("dlss", same("DLSS")), ("fsr", same("FSR"))], live: false },
    Item { var: FG_TIMES, label: t("REQUESTED FG MULTIPLIER", "帧生成请求倍数"), values: &[("0", t("OFF", "关")), ("2", same("2×")), ("3", same("3×")), ("4", same("4×")), ("5", same("5×")), ("6", same("6×"))], live: false },
    Item { var: "VICTORY_MENU_FPS", label: t("FRAME RATE CAP", "帧率上限"), values: &[("1000", t("NONE", "不限")), ("120", same("120")), ("60", same("60")), ("30", t("30 (THE GAME)", "30（游戏默认）"))], live: false },
    Item { var: "VICTORY_FPS_LINE", label: t("FPS AT THE TOP", "顶部帧率显示"), values: &[("1", t("ON", "开")), ("0", t("OFF", "关"))], live: true },
    Item { var: "VICTORY_PANEL", label: t("STATS PANEL (F3)", "性能面板（F3）"), values: &[("0", t("OFF", "关")), ("1", t("ON", "开"))], live: true },
    Item { var: "VICTORY_FULLSCREEN", label: t("FULLSCREEN (NO BORDER)", "无边框全屏"), values: UNSET_ON, live: false },
    Item { var: "VICTORY_MOUSE_CAPTURE", label: t("MOUSE CAPTURE", "捕获鼠标"), values: UNSET_ON, live: false },
    Item { var: "VICTORY_IME_ENGLISH", label: t("ENGLISH KEYBOARD", "英文键盘"), values: UNSET_ON, live: false },
    // The layer's switches.
    Item { var: "VICTORY_DLSS_PRESET", label: t("DLSS MODEL", "DLSS 模型"), values: &[("", t("DEFAULT", "默认")), ("k", same("K")), ("j", same("J")), ("m", same("M")), ("l", same("L"))], live: false },
    Item { var: "VICTORY_BVH_BUILDER", label: t("RAY TRACING (BVH, RESTART)", "光线追踪（BVH，需重启）"), values: UNSET_ON, live: false },
    Item { var: "VICTORY_CARD_BUFFERS_MIN_KB", label: t("CARD COMPARES FROM (KB)", "显卡比较起始大小（KB）"), values: &[("", t("DEFAULT", "默认")), ("64", same("64")), ("1024", same("1024"))], live: false },
];

pub(super) const ACTIONS: [Text; 4] = [
    t("SAVE AND RESTART NOW", "保存并立即重启"),
    t("SAVE FOR NEXT START", "保存设置供下次启动使用"),
    t("RESET ALL TO PLAY DEFAULTS", "恢复启动器默认设置"),
    t("CLOSE", "关闭菜单"),
];

pub(super) const TITLE: Text = t(
    "SETTINGS     F1 OR ESC CLOSES",
    "设置     按 F1 或 Esc 关闭",
);
pub(super) const HELP: Text = t(
    "UP/DOWN: SELECT    LEFT/RIGHT: CHANGE    ENTER: ACTIVATE",
    "上下键：选择　左右键：切换　回车：执行",
);
pub(super) const FG_INFO: Text = t(
    "FG adds display frames, not rendered FPS. FSR FG: 2× max.",
    "帧生成仅增加显示帧，不提高实际渲染 FPS。FSR 帧生成最高 2×。",
);
pub(super) const LIVE_REQUEST: Text = t("LIVE REQUEST", "即时请求");
pub(super) const AFTER_RESTART: Text = t("AFTER RESTART", "需重启");
pub(super) const LEGEND: Text = t(
    "* = UNSAVED. SAVE FOR NEXT START; LIVE = NO RESTART.",
    "* 表示尚未保存。保存后下次启动沿用；“即时”表示无需重启。",
);
pub(super) const DEFAULT: Text = t("DEFAULT", "默认");
pub(super) const LIVE: Text = t("LIVE", "即时");
pub(super) const LANGUAGE_CHANGED: Text = t(
    "LANGUAGE CHANGED. SAVE TO KEEP IT FOR NEXT START.",
    "语言已切换。请保存设置以便下次启动时沿用。",
);
pub(super) const NO_FILE: Text = t(
    "NO SETTINGS FILE: START WITH VICTORY PLAY",
    "未指定设置文件。请通过 victory play 启动。",
);
pub(super) const SAVED: Text = t("SAVED FOR THE NEXT START", "设置已保存，下次启动时使用。");
pub(super) const SAVE_FAILED: Text = t("COULD NOT SAVE THE SETTINGS FILE", "无法保存设置文件。");
pub(super) const MANUAL_RESTART: Text = t(
    "SAVED. PLEASE RESTART THE LAUNCHER",
    "已保存，请手动重启启动器。",
);
pub(super) const RESTART_FAILED: Text = t("SAVED, BUT THE RESTART FAILED", "已保存，但重启失败。");
pub(super) const RESET: Text = t(
    "RESET. PLAY DEFAULTS AT THE NEXT START",
    "已重置，下次启动时使用默认设置。",
);
pub(super) const RESET_FAILED: Text = t("COULD NOT RESET THE SETTINGS FILE", "无法重置设置文件。");
