//! Process-wide wave32 translation choices shared by emission and the disk cache.
use std::sync::OnceLock;

pub(super) struct Forms {
    pub tile_slots: bool,
    pub keep_loop_skips: bool,
}

pub(super) fn current() -> &'static Forms {
    static FORMS: OnceLock<Forms> = OnceLock::new();
    FORMS.get_or_init(|| {
        let enabled = |key| std::env::var_os(key).is_none_or(|v| v != "0");
        Forms {
            tile_slots: enabled("VICTORY_WATER_TILE_SLOTS"),
            keep_loop_skips: enabled("VICTORY_WAVE_LOOP_SKIPS"),
        }
    })
}

/// The host capabilities and effective (not raw environment) choices which
/// distinguish translations. Neither wave32 transform is used on wave64 hosts.
pub fn translation_host_settings() -> [u32; 5] {
    let [wave, limit, raw, rdna] = super::host_settings();
    let bits = if wave == 32 {
        let f = current();
        u32::from(f.tile_slots) | (u32::from(f.keep_loop_skips) << 1)
    } else {
        0
    };
    [wave, limit, raw, rdna, bits]
}
