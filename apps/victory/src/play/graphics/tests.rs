//! Offline launch decisions. No real adapter, process environment, game, SDK,
//! network or writable F1 profile is needed for this matrix.
use super::*;
use crate::play::parse_menu;

const SR: Nvidia = Nvidia {
    dlss: true,
    framegen: false,
};
const FG: Nvidia = Nvidia {
    dlss: false,
    framegen: true,
};
const NONE: Nvidia = Nvidia {
    dlss: false,
    framegen: false,
};

fn only_want(
    o: &LaunchOptions,
    menu: &str,
    gpu: Option<Nvidia>,
    wanted: Nvidia,
    installed: Nvidia,
) -> Settings {
    let called = std::cell::Cell::new(false);
    let probed = std::cell::Cell::new(false);
    let s = resolve_settings(
        o,
        &parse_menu(menu),
        || {
            probed.set(true);
            gpu.expect("must not probe the adapter")
        },
        |request, dir| {
            assert!(request.any(), "empty SDK lookup");
            assert_eq!(request, wanted);
            called.set(true);
            Some((dir.unwrap_or(Path::new("sdk")).to_owned(), installed))
        },
    )
    .unwrap();
    assert_eq!(called.get(), wanted.any(), "SDK lookup");
    assert_eq!(probed.get(), gpu.is_some(), "adapter probe");
    s
}

/// [DLSS SR, PC FSR SR, DLSS-G, FSR FG] are independent requests, not the
/// saved preference and not a claim that the runtime accepted the adapter.
fn flags(s: &Settings) -> [bool; 4] {
    [
        "VICTORY_DLSS",
        "VICTORY_PC_FSR",
        "VICTORY_FRAMEGEN",
        "VICTORY_FSR_FRAMEGEN",
    ]
    .map(|k| s.get(k).is_some_and(|v| v == "1"))
}

#[test]
fn clean_start_only_requests_auto_quality_and_never_loads_fg() {
    for gpu in [NONE, SR, Nvidia::ALL] {
        let s = only_want(
            &LaunchOptions::default(),
            "",
            Some(gpu),
            if gpu.dlss { SR } else { NONE },
            Nvidia::ALL,
        );
        assert_eq!(flags(&s), [gpu.dlss, true, false, false]);
        assert_eq!(s["VICTORY_MENU_UPSCALER"], "auto");
        assert_eq!(s["VICTORY_DLSS_MODE"], "quality");
        assert_eq!(s["VICTORY_MENU_FG_TYPE"], "auto");
        assert_eq!(s["VICTORY_MENU_FRAMEGEN"], "0");
        for k in [
            "VICTORY_FRAMEGEN_X",
            "VICTORY_ASYNC_SUBMIT",
            "VICTORY_TEXTURE_ROOM_PERCENT",
            "VICTORY_FRAME_INTERVAL_US",
        ] {
            assert!(!s.contains_key(k), "{k}");
        }
    }
}

#[test]
fn no_bvh_uses_the_estimates_unless_explicitly_overridden() {
    let mut o = LaunchOptions {
        upscaler: Some("off".into()),
        ..Default::default()
    };
    let check = |o: &LaunchOptions, menu: &str, expected| {
        let s = only_want(o, menu, None, NONE, NONE);
        assert_eq!(
            ["VICTORY_BVH_BUILDER", "VICTORY_AMBIENT", "VICTORY_AMBIENT_SPECULAR"]
                .map(|k| s.get(k).map(String::as_str)),
            expected,
        );
    };
    check(&o, "", [None, Some("0.8"), Some("1")]);
    check(&o, "VICTORY_BVH_BUILDER=", [None, Some("0.8"), Some("1")]);
    check(&o, "VICTORY_BVH_BUILDER=1", [Some("1"), None, None]);
    check(
        &o,
        "VICTORY_AMBIENT=\nVICTORY_AMBIENT_SPECULAR=0.5",
        [None, None, Some("0.5")],
    );
    o.more = vec!["VICTORY_BVH_BUILDER=0".into(), "VICTORY_AMBIENT=0.6".into()];
    check(&o, "VICTORY_BVH_BUILDER=1", [Some("0"), Some("0.6"), Some("1")]);
    o.more = vec!["VICTORY_BVH_BUILDER=1".into()];
    check(&o, "VICTORY_BVH_BUILDER=", [Some("1"), None, None]);
}

#[test]
fn retired_renderer_choices_are_not_forwarded_from_f1_or_cli() {
    let mut o = LaunchOptions {
        upscaler: Some("off".into()),
        ..Default::default()
    };
    o.more = vec!["victory_water_light=0".into(), "VICTORY_RT_RESOLVE=1".into()];
    let s = only_want(
        &o,
        "VICTORY_WATER_LIGHT=1\nVICTORY_LEAVE_OUT=old\nVICTORY_AMBIENT_AIR=1.5\nVICTORY_AMBIENT_ONCE=1\nVICTORY_AMBIENT_SHADE=0,0\nVICTORY_ACTIVATE_RAYS=0",
        None,
        NONE,
        NONE,
    );
    for k in [
        "VICTORY_WATER_LIGHT",
        "VICTORY_LEAVE_OUT",
        "VICTORY_AMBIENT_AIR",
        "VICTORY_AMBIENT_ONCE",
        "VICTORY_AMBIENT_SHADE",
        "VICTORY_ACTIVATE_RAYS",
        "VICTORY_RT_RESOLVE",
    ] {
        assert!(!s.contains_key(k), "{k}");
    }
}

#[test]
fn auto_handles_mixed_gpus_and_partial_installations_per_feature() {
    let o = LaunchOptions {
        framegen: Some(5),
        ..Default::default()
    };
    for (gpu, found, dlss, dlssg) in [
        (Nvidia::ALL, Nvidia::ALL, true, true),
        (Nvidia::ALL, SR, true, false),
        (Nvidia::ALL, FG, false, true),
        (Nvidia::ALL, NONE, false, false),
        (SR, Nvidia::ALL, true, false),
        (NONE, Nvidia::ALL, false, false),
    ] {
        let s = only_want(&o, "", Some(gpu), gpu, found);
        assert_eq!(flags(&s), [dlss, true, dlssg, true]);
        assert_eq!(s["VICTORY_FRAMEGEN_X"], if dlssg { "5" } else { "2" });
        assert_eq!(s["VICTORY_MENU_FRAMEGEN"], "5");
        assert_eq!(s["VICTORY_ASYNC_SUBMIT"], "1");
    }
}

#[test]
fn saved_legacy_preferences_survive_without_implicitly_enabling_standby() {
    let o = LaunchOptions::default();
    let s = only_want(
        &o,
        "VICTORY_MENU_DLSS=balanced\nVICTORY_MENU_FRAMEGEN=0",
        Some(Nvidia::ALL),
        SR,
        SR,
    );
    assert_eq!(flags(&s), [true, false, false, false]);
    assert_eq!(s["VICTORY_DLSS_MODE"], "balanced");
    let s = only_want(
        &o,
        "VICTORY_MENU_DLSS=off\nVICTORY_MENU_FRAMEGEN=1",
        Some(Nvidia::ALL),
        FG,
        FG,
    );
    assert_eq!(flags(&s), [false, false, true, true]);
    assert_eq!(s["VICTORY_MENU_UPSCALER"], "off");
    assert_eq!(s["VICTORY_FRAMEGEN_X"], "2");
    // Last saved values win; editing a new backend supersedes stale legacy off.
    let s = only_want(
        &o,
        "VICTORY_MENU_DLSS=off\nVICTORY_MENU_UPSCALER=dlss\nVICTORY_MENU_UPSCALER=fsr\nVICTORY_MENU_FG_TYPE=fsr\nVICTORY_MENU_FRAMEGEN=6",
        None,
        NONE,
        NONE,
    );
    assert_eq!(flags(&s), [false, true, false, true]);
    assert_eq!(s["VICTORY_MENU_UPSCALER"], "fsr");
    assert_eq!(s["VICTORY_DLSS_MODE"], "quality");
    assert_eq!(s["VICTORY_MENU_FRAMEGEN"], "6");
    assert_eq!(s["VICTORY_FRAMEGEN_X"], "2");
}

#[test]
fn sr_and_fg_backend_choice_do_not_contaminate_each_other() {
    for (sr, fg, wants, expected) in [
        ("off", "dlss", FG, [false, false, true, false]),
        ("off", "fsr", NONE, [false, false, false, true]),
        ("fsr", "dlss", FG, [false, true, true, false]),
        ("dlss", "fsr", SR, [true, false, false, true]),
        ("auto", "auto", Nvidia::ALL, [true, true, true, true]),
    ] {
        let o = LaunchOptions {
            upscaler: Some(sr.into()),
            fg_type: Some(fg.into()),
            framegen: Some(3),
            ..Default::default()
        };
        let s = only_want(
            &o,
            "VICTORY_MENU_DLSS=off\nVICTORY_MENU_FRAMEGEN=0",
            wants.any().then_some(Nvidia::ALL),
            wants,
            wants,
        );
        assert_eq!(flags(&s), expected, "{sr}/{fg}");
    }
    let menu = "VICTORY_MENU_DLSS=performance\nVICTORY_MENU_UPSCALER=dlss\nVICTORY_MENU_FG_TYPE=dlss\nVICTORY_MENU_FRAMEGEN=4";
    for (installed, flags_) in [
        (SR, [true, false, false, true]),
        (FG, [false, true, true, false]),
    ] {
        let s = only_want(
            &LaunchOptions::default(),
            menu,
            Some(Nvidia::ALL),
            Nvidia::ALL,
            installed,
        );
        assert_eq!(flags(&s), flags_);
        assert_eq!(s["VICTORY_MENU_UPSCALER"], "dlss");
        assert_eq!(s["VICTORY_MENU_DLSS"], "performance");
        assert_eq!(s["VICTORY_MENU_FG_TYPE"], "dlss");
        assert_eq!(s["VICTORY_MENU_FRAMEGEN"], "4");
    }
}

#[test]
fn no_nvidia_lookups_for_forced_fsr_explicit_off_or_warp() {
    let saved =
        "VICTORY_MENU_DLSS=balanced\nVICTORY_MENU_FRAMEGEN=4\nVICTORY_DLSS=1\nVICTORY_FRAMEGEN=1";
    let mut o = LaunchOptions {
        dlss: Some("off".into()),
        more: vec![
            "VICTORY_DLSS_PRESET=obsolete".into(),
            "VICTORY_DLSS_MODE=obsolete".into(),
        ],
        ..Default::default()
    };
    assert_eq!(flags(&only_want(&o, saved, None, NONE, NONE)), [false; 4]);
    o = LaunchOptions {
        upscaler: Some("fsr".into()),
        fg_type: Some("fsr".into()),
        ..Default::default()
    };
    let s = only_want(&o, saved, None, NONE, NONE);
    assert_eq!(flags(&s), [false, true, false, true]);
    o = LaunchOptions {
        framegen: Some(4),
        more: vec!["VICTORY_D3D12_WARP=1".into()],
        ..Default::default()
    };
    let s = only_want(&o, "", None, NONE, NONE);
    assert_eq!(flags(&s), [false, true, false, true]);
    // FSR switches given through --set are also explicit AMD choices.
    o.more = vec!["VICTORY_PC_FSR=1".into(), "VICTORY_FSR_FRAMEGEN=1".into()];
    assert_eq!(
        flags(&only_want(&o, "", None, NONE, NONE)),
        [false, true, false, true]
    );
    o.more = vec![
        "VICTORY_DLSS=1".into(),
        "victory_dlss=0".into(),
        "VICTORY_FRAMEGEN=0".into(),
    ];
    assert_eq!(
        flags(&only_want(&o, saved, None, NONE, NONE)),
        [false, false, false, true]
    );
}

#[test]
fn explicitly_disabled_submission_line_is_not_forced_for_dlssg() {
    let mut o = LaunchOptions {
        upscaler: Some("off".into()),
        fg_type: Some("dlss".into()),
        framegen: Some(4),
        more: vec!["VICTORY_ASYNC_SUBMIT=0".into()],
        ..Default::default()
    };
    let s = only_want(&o, "", None, NONE, NONE);
    assert_eq!(s["VICTORY_ASYNC_SUBMIT"], "0");
    assert!(!s.contains_key("VICTORY_FRAMEGEN_X"));
    assert_eq!(flags(&s), [false, false, false, false]);
    o.more.push("VICTORY_THIN=1".into());
    let s = only_want(&o, "", Some(Nvidia::ALL), FG, FG);
    assert_eq!(s["VICTORY_ASYNC_SUBMIT"], "0");
    assert_eq!(s["VICTORY_FRAMEGEN_X"], "4");
    assert_eq!(flags(&s), [false, false, true, false]);
}

#[test]
fn raw_enables_modifiers_and_final_directory_are_resolved_before_discovery() {
    let mut o = LaunchOptions {
        dlss: Some("off".into()),
        no_framegen_ready: true,
        ..Default::default()
    };
    let saved = "VICTORY_STREAMLINE_DIR=old\nVICTORY_MENU_DLSS=quality\nVICTORY_MENU_FRAMEGEN=4";
    o.more = [
        "VICTORY_DLSS_MODE=quality",
        "VICTORY_FRAMEGEN_X=6",
        "VICTORY_DLSS_PRESET=k",
        "VICTORY_STREAMLINE_DIR=unused",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(flags(&only_want(&o, saved, None, NONE, NONE)), [false; 4]);
    o.more.extend(
        [
            "VICTORY_FRAMEGEN=1",
            "VICTORY_FRAMEGEN_X=0",
            "victory_streamline_dir=final",
            "VICTORY_FIDELITYFX_DIR=amd",
        ]
        .map(String::from),
    );
    let s = resolve_settings(
        &o,
        &parse_menu(saved),
        || Nvidia::ALL,
        |request, dir| {
            assert_eq!(request, FG);
            assert_eq!(dir, Some(Path::new("final")));
            Some((dir.unwrap().to_owned(), request))
        },
    )
    .unwrap();
    assert_eq!(flags(&s), [false, false, true, false]);
    assert_eq!(s["VICTORY_STREAMLINE_DIR"], "final");
    assert_eq!(s["VICTORY_FIDELITYFX_DIR"], "amd");
    assert!(crate::play::KEPT.contains(&"VICTORY_FIDELITYFX_DIR"));
    assert_eq!(s["VICTORY_FRAMEGEN_X"], "0");
    assert_eq!(s["VICTORY_TEXTURE_ROOM_PERCENT"], "86");
    o.more.push("VICTORY_DLSS_MODE=bogus".into());
    assert!(
        resolve_settings(
            &o,
            &[],
            || Nvidia::ALL,
            |_, _| panic!("invalid active scale must not prompt")
        )
        .is_err()
    );
    o.more = vec![
        "VICTORY_MENU_UPSCALER=auto".into(),
        "VICTORY_MENU_DLSS=performance".into(),
        "VICTORY_MENU_FRAMEGEN=0".into(),
    ];
    let s = only_want(&o, saved, Some(Nvidia::ALL), SR, SR);
    assert_eq!(flags(&s), [true, true, false, false]);
    assert_eq!(s["VICTORY_DLSS_MODE"], "performance");
}
