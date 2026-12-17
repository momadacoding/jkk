//! 应用级设置（与仓库无关）：关窗是否进托盘、呼出主界面的全局快捷键、SVN 自动跟进、后台自动 Fetch。
//!
//! 落在 `app_config_dir()/settings.json`，与 `session.json` 同目录。

use crate::error::{GitError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::str::FromStr;
use tauri_plugin_global_shortcut::{Modifiers, Shortcut};

/// 默认的呼出快捷键。
///
/// 避开 `Ctrl+Shift+<字母>`：浏览器和 IDE 大量占用（`Ctrl+Shift+J` 是浏览器控制台），
/// 注册成全局快捷键后会把它们的功能整个吞掉。`Ctrl+Alt+J` 撞车的少，J 取自 jkk。
pub const DEFAULT_SHOW_SHORTCUT: &str = "Ctrl+Alt+J";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    /// 点窗口 × 时隐藏到托盘（`true`）还是直接退出（`false`）。
    #[serde(default = "default_close_to_tray")]
    pub close_to_tray: bool,
    /// 呼出主界面的全局快捷键；`None` 表示用户关掉了。
    ///
    /// 字段缺失取默认值，显式写 `null` 保持关闭——两者必须区分，
    /// 否则用户关掉的快捷键会在下次启动时被默认值「复活」。
    #[serde(default = "default_show_shortcut")]
    pub show_shortcut: Option<String>,
    /// SVN 混合仓库里 TortoiseSVN 提交 / 更新之后自动跟进（事故分析 6.12）。默认开（用户
    /// 2026-10-30 选定）；关掉后回到横幅上的「跟进」按钮。所有混合仓库共用这一个开关。
    #[serde(default = "default_svn_auto_follow")]
    pub svn_auto_follow: bool,
    /// 打开着的 git 仓库在后台定时 fetch（`git_remote::auto_fetch`）。默认开：用户点名要的功能
    /// （2026-12-16），设置里可关。
    #[serde(default = "default_auto_fetch")]
    pub auto_fetch: bool,
    /// 自动 Fetch 的间隔（分钟），[`AUTO_FETCH_MIN_MINUTES`]..=[`AUTO_FETCH_MAX_MINUTES`]。
    /// 关掉自动 Fetch 时也留着，再打开时还是原来的值。
    #[serde(default = "default_auto_fetch_minutes")]
    pub auto_fetch_minutes: u32,
}

/// 自动 Fetch 间隔的下限：再短就是在频繁敲远程服务器的门。
pub const AUTO_FETCH_MIN_MINUTES: u32 = 5;
/// 自动 Fetch 间隔的上限：一天。
pub const AUTO_FETCH_MAX_MINUTES: u32 = 1440;

/// 把间隔夹进允许的范围。读文件和设置框保存都过这一道，手改文件写出界的值也不会生效。
pub fn clamp_auto_fetch_minutes(minutes: u32) -> u32 {
    minutes.clamp(AUTO_FETCH_MIN_MINUTES, AUTO_FETCH_MAX_MINUTES)
}

fn default_auto_fetch() -> bool {
    true
}

/// 与 GitComet 的默认间隔相同。
fn default_auto_fetch_minutes() -> u32 {
    30
}

fn default_close_to_tray() -> bool {
    true
}

fn default_svn_auto_follow() -> bool {
    true
}

fn default_show_shortcut() -> Option<String> {
    Some(DEFAULT_SHOW_SHORTCUT.to_string())
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            close_to_tray: default_close_to_tray(),
            show_shortcut: default_show_shortcut(),
            svn_auto_follow: default_svn_auto_follow(),
            auto_fetch: default_auto_fetch(),
            auto_fetch_minutes: default_auto_fetch_minutes(),
        }
    }
}

/// 读取设置；文件不存在或解析失败都退回默认值。
///
/// 和 `session.json` 同一取舍：这份文件只由设置框写，坏了只可能是写到一半被打断，
/// 退回默认值比把解析错误顶到启动路径上更有用。
pub fn load_from(path: &Path) -> AppSettings {
    let Ok(text) = std::fs::read_to_string(path) else {
        return AppSettings::default();
    };
    let mut settings: AppSettings = serde_json::from_str(&text).unwrap_or_default();
    settings.auto_fetch_minutes = clamp_auto_fetch_minutes(settings.auto_fetch_minutes);
    settings
}

pub fn save_to(path: &Path, settings: &AppSettings) -> Result<()> {
    let text = serde_json::to_string_pretty(settings)
        .map_err(|e| GitError::new("settings", e.to_string()))?;
    crate::engine::session::write_atomic(path, &text)
}

/// 解析并校验一个快捷键字符串。
///
/// 解析器本身接受单键（`"J"`、`"F5"`）和只带 Shift 的组合，但这些注册成**全局**
/// 快捷键后，用户在任何程序里都再也打不出那个字符、按不出那个功能键，
/// 所以要求至少带 Ctrl / Alt / Super 之一。
pub fn validate_shortcut(text: &str) -> Result<Shortcut> {
    let shortcut = Shortcut::from_str(text)
        .map_err(|e| GitError::new("settings", format!("快捷键「{text}」无法识别：{e}")))?;
    if !shortcut
        .mods
        .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SUPER)
    {
        return Err(GitError::new(
            "settings",
            format!("快捷键「{text}」至少要带 Ctrl、Alt 或 Win 中的一个"),
        ));
    }
    Ok(shortcut)
}
