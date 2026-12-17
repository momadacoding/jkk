#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
use app_lib::engine::app_settings::{self, AppSettings, DEFAULT_SHOW_SHORTCUT};
use std::fs;
use tempfile::TempDir;

#[test]
fn missing_file_yields_defaults() {
    let dir = TempDir::new().unwrap();
    let s = app_settings::load_from(&dir.path().join("nope").join("settings.json"));
    assert_eq!(s, AppSettings::default());
    // 默认值本身就是需求：关窗进托盘，快捷键开着
    assert!(s.close_to_tray);
    assert_eq!(s.show_shortcut.as_deref(), Some(DEFAULT_SHOW_SHORTCUT));
}

#[test]
fn corrupt_file_yields_defaults() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, "{ not json").unwrap();
    assert_eq!(app_settings::load_from(&path), AppSettings::default());
}

#[test]
fn missing_fields_fall_back_to_their_own_defaults() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{ "closeToTray": false }"#).unwrap();
    let s = app_settings::load_from(&path);
    assert!(!s.close_to_tray);
    assert_eq!(s.show_shortcut.as_deref(), Some(DEFAULT_SHOW_SHORTCUT));
}

#[test]
fn a_settings_file_from_before_auto_follow_turns_it_on() {
    // 0.7.3 写的文件没有这个字段：升级之后自动跟进默认开（事故分析 6.12，用户 2026-10-30 选定）
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(
        &path,
        r#"{ "closeToTray": true, "showShortcut": "Ctrl+Alt+J" }"#,
    )
    .unwrap();
    assert!(app_settings::load_from(&path).svn_auto_follow);
    assert!(AppSettings::default().svn_auto_follow);

    fs::write(&path, r#"{ "svnAutoFollow": false }"#).unwrap();
    assert!(
        !app_settings::load_from(&path).svn_auto_follow,
        "关掉的要留着关"
    );
}

#[test]
fn auto_fetch_defaults_on_every_30_minutes_and_old_files_get_it() {
    assert!(AppSettings::default().auto_fetch);
    assert_eq!(AppSettings::default().auto_fetch_minutes, 30);
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.json");
    // 0.11 写的文件没有这两项
    fs::write(&path, r#"{ "closeToTray": true, "svnAutoFollow": false }"#).unwrap();
    let s = app_settings::load_from(&path);
    assert!(s.auto_fetch);
    assert_eq!(s.auto_fetch_minutes, 30);
    assert!(!s.svn_auto_follow, "别的字段照旧");

    fs::write(&path, r#"{ "autoFetch": false, "autoFetchMinutes": 45 }"#).unwrap();
    let s = app_settings::load_from(&path);
    assert!(!s.auto_fetch, "关掉的要留着关");
    assert_eq!(s.auto_fetch_minutes, 45, "关掉时也记得间隔");
}

#[test]
fn auto_fetch_interval_is_kept_within_5_to_1440_minutes() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.json");
    for (written, loaded) in [
        (0, 5),
        (1, 5),
        (5, 5),
        (60, 60),
        (1440, 1440),
        (100000, 1440),
    ] {
        fs::write(&path, format!(r#"{{ "autoFetchMinutes": {written} }}"#)).unwrap();
        assert_eq!(
            app_settings::load_from(&path).auto_fetch_minutes,
            loaded,
            "文件里写 {written}"
        );
        assert_eq!(app_settings::clamp_auto_fetch_minutes(written), loaded);
    }
    // 负数、小数不是合法的 u32：整份文件按坏文件处理之前，先确认不会 panic
    fs::write(&path, r#"{ "autoFetchMinutes": -3 }"#).unwrap();
    assert_eq!(app_settings::load_from(&path), AppSettings::default());
}

#[test]
fn explicit_null_shortcut_stays_disabled() {
    // 用户主动关掉快捷键后，下次启动不能被默认值「复活」
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{ "closeToTray": true, "showShortcut": null }"#).unwrap();
    assert_eq!(app_settings::load_from(&path).show_shortcut, None);
}

#[test]
fn save_then_load_round_trips_and_overwrites() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("sub").join("settings.json");
    let first = AppSettings {
        close_to_tray: false,
        show_shortcut: None,
        svn_auto_follow: false,
        auto_fetch: false,
        auto_fetch_minutes: 7,
    };
    app_settings::save_to(&path, &first).unwrap();
    assert_eq!(app_settings::load_from(&path), first);

    let second = AppSettings {
        close_to_tray: true,
        show_shortcut: Some("Ctrl+Shift+F12".into()),
        svn_auto_follow: true,
        auto_fetch: true,
        auto_fetch_minutes: 1440,
    };
    app_settings::save_to(&path, &second).unwrap();
    assert_eq!(app_settings::load_from(&path), second);

    // 原子写不能在目录里留下临时文件
    let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n != "settings.json")
        .collect();
    assert!(leftovers.is_empty(), "残留文件：{leftovers:?}");
}

#[test]
fn validate_accepts_combos_with_a_real_modifier() {
    for ok in [
        "Ctrl+Alt+J",
        "Alt+F1",
        "Super+Space",
        "Ctrl+Shift+Backquote",
        "ctrl+alt+j",
        // 以下是前端 captureShortcut 会产出的形态（tests/vitest/appSettings.test.ts），
        // 两侧的键名表一旦漂移，用户录下的快捷键会在保存时被拒
        "Ctrl+Alt+Shift+Super+F12",
        "Ctrl+Shift+1",
        "Ctrl+ArrowUp",
        "Ctrl+Numpad5",
        "Ctrl+NumpadAdd",
        "Ctrl+Space",
        "Ctrl+Backquote",
    ] {
        assert!(app_settings::validate_shortcut(ok).is_ok(), "{ok} 应该合法");
    }
}

#[test]
fn validate_rejects_bare_keys_shift_only_and_garbage() {
    // 单键 / 只带 Shift 的组合注册成全局快捷键后，用户在任何程序里都打不出这个字
    for bad in [
        "",
        "J",
        "F5",
        "Shift+J",
        "Ctrl+Alt+",
        "Ctrl+Alt+NoSuchKey",
        "Ctrl+J+K",
        "+",
    ] {
        assert!(
            app_settings::validate_shortcut(bad).is_err(),
            "{bad:?} 应该被拒绝"
        );
    }
}
