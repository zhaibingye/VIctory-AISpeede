//! Process-wide wave32 translation choices shared by emission and the disk cache.
use std::sync::OnceLock;

pub(super) const LOOP_SKIPS: &str = "VICTORY_WAVE_LOOP_SKIPS";

pub(super) struct Forms {
    pub keep_loop_skips: bool,
}

pub(super) fn current() -> &'static Forms {
    static FORMS: OnceLock<Forms> = OnceLock::new();
    FORMS.get_or_init(|| Forms {
        keep_loop_skips: std::env::var_os(LOOP_SKIPS).is_none_or(|v| v != "0"),
    })
}

/// The host capabilities and effective (not raw environment) choices which
/// distinguish translations. The wave32 loop transform is not used on wave64 hosts.
pub fn translation_host_settings() -> [u32; 5] {
    let [wave, limit, raw, rdna] = super::host_settings();
    let keep_loop_skips = wave == 32 && current().keep_loop_skips;
    [wave, limit, raw, rdna, u32::from(keep_loop_skips)]
}
