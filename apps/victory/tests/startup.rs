//! Offline, user-facing checks: no game files, SDK downloads or title execution.
use std::process::{Command, Output};

fn victory() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_victory"));
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("VICTORY_")
        {
            cmd.env_remove(key);
        }
    }
    cmd
}

fn assert_error(out: Output, code: i32, details: &[&str]) {
    let text = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(code), "{text}");
    for detail in details {
        assert!(text.contains(detail), "expected {detail:?} in {text:?}");
    }
}

#[test]
fn common_launch_argument_errors_explain_the_fix() {
    for (args, details) in [
        (&["run"][..], &["缺少", "<EXE>"][..]),
        (
            &["run", "x", "--console"],
            &["指定一个值", "--console", "series-x"],
        ),
        (
            &["run", "x", "--console", "invalid"],
            &["无效", "invalid", "series-s"],
        ),
        (
            &["run", "x", "--series-s", "--console", "series-s"],
            &["不能同时", "--series-s", "--console"],
        ),
        (&["run", "--no-such-flag"], &["无法识别", "--no-such-flag"]),
    ] {
        assert_error(victory().args(args).output().unwrap(), 2, details);
    }
}

#[test]
fn help_and_developer_commands_still_use_clap() {
    for args in [
        &["--version"][..],
        &["--help"],
        &["run", "--help"],
        &["help", "run"],
    ] {
        let out = victory().args(args).output().unwrap();
        assert!(out.status.success() && !out.stdout.is_empty() && out.stderr.is_empty());
    }
    assert_error(
        victory().args(["inspect", "--unknown"]).output().unwrap(),
        2,
        &["unexpected argument", "--unknown"],
    );
}

#[cfg(windows)]
#[test]
fn an_invalid_restart_handoff_is_rejected_before_cli_dispatch() {
    let out = victory()
        .env("VICTORY_RELAUNCHED_FROM", "not a handle")
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.stdout.is_empty());
    assert_error(
        out,
        1,
        &["无法等待上一个 VIctory 进程退出", "invalid predecessor handle"],
    );
}

#[cfg(windows)]
#[test]
fn play_and_run_flag_errors_do_not_start_the_game() {
    assert_error(
        victory()
            .args(["play", "--framegen", "12"])
            .output()
            .unwrap(),
        2,
        &["无效", "--framegen", "12", "2..=6"],
    );
    assert_error(
        victory()
            .args(["run", "x", "--engine-defaults"])
            .output()
            .unwrap(),
        2,
        &["缺少", "--execute"],
    );
    for args in [
        &["run", "x", "--fps", "30"][..],
        &["run", "x", "--execute", "--engine-defaults", "--fps", "30"],
    ] {
        assert_error(
            victory().args(args).output().unwrap(),
            1,
            &["图形选项", "run --execute", "--engine-defaults"],
        );
    }
}

#[cfg(windows)]
#[test]
fn failing_launches_preserve_paths_causes_and_play_log() {
    // Isolate even the settings and log rotation. The only "executable" here is text.
    let dir = std::env::temp_dir().join(format!(
        "victory 启动检查 {}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    struct Clean(std::path::PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _clean = Clean(dir.clone());
    let launch = || {
        let mut cmd = victory();
        cmd.current_dir(&dir)
            .env("LOCALAPPDATA", &dir)
            .env("VICTORY_GAME_DIR", dir.join("missing"));
        cmd
    };
    assert_error(
        launch().output().unwrap(),
        1,
        &["游戏启动失败", "missing", "game_scarlett_master.exe"],
    );
    let missing = dir.join("不存在.exe");
    let os_error = std::fs::read(&missing).unwrap_err().to_string();
    assert_error(
        launch().arg("run").arg(&missing).output().unwrap(),
        1,
        &[
            "无法读取游戏入口文件",
            &missing.to_string_lossy(),
            &os_error,
        ],
    );
    let invalid = dir.join("无效入口.exe");
    std::fs::write(&invalid, b"not an executable").unwrap();
    let out = launch()
        .arg("play")
        .arg(&invalid)
        // Inactive SDK options from an older profile must not block ordinary play.
        .args(["--dlss", "off", "--set", "VICTORY_DLSS_PRESET=obsolete",
               "--set", "VICTORY_DLSS_MODE=obsolete", "--set", "VICTORY_SKIP_CPU_CHECK=1"])
        .output()
        .unwrap();
    assert_error(
        out,
        1,
        &[
            "游戏启动失败",
            "无法解析或准备游戏映像",
            "无效入口.exe",
            "malformed image",
        ],
    );
    let logs = std::fs::read_dir(dir.join("victory/logs")).unwrap();
    assert!(
        logs.flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("play-")
                && e.metadata().unwrap().len() > 0)
    );
}
