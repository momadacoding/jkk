use crate::desktop::{AppSettingsView, DesktopState};
use crate::error::Result;
use tauri::{AppHandle, State};

#[tauri::command(async)]
pub fn read_app_settings(state: State<'_, DesktopState>) -> AppSettingsView {
    state.view()
}

/// 设置框开始 / 结束录快捷键。录制期间按下全局快捷键只呼出、不隐藏，见 `desktop::shortcut_action`。
///
/// async 命令各自落在线程池上，先后发出的两次调用不保证按序执行；
/// 顺序由前端保证（`setShortcutRecording` 串行发送），这里只管写原子量。
#[tauri::command(async)]
pub fn set_shortcut_recording(state: State<'_, DesktopState>, recording: bool) {
    state.set_recording_shortcut(recording);
}

/// 保存应用设置。`show_shortcut` 传 `null` 表示关掉快捷键。
///
/// 用 async 命令：换快捷键要派到主线程执行注册，放在工作线程上等，不占住主线程的事件循环。
/// （同步命令跑在主线程上时，插件会直接就地执行，不会自锁；选 async 只是不阻塞 UI。）
#[tauri::command(async)]
pub fn save_app_settings(
    app: AppHandle,
    state: State<'_, DesktopState>,
    close_to_tray: bool,
    show_shortcut: Option<String>,
) -> Result<AppSettingsView> {
    state.apply(&app, close_to_tray, show_shortcut)
}

/// 打开 / 关掉 SVN 自动跟进（事故分析 6.12）。JS 侧是 `invoke('set_svn_auto_follow', { enabled })`。
#[tauri::command(async)]
pub fn set_svn_auto_follow(
    state: State<'_, DesktopState>,
    enabled: bool,
) -> Result<AppSettingsView> {
    state.set_svn_auto_follow(enabled)
}

/// 打开 / 关掉后台自动 Fetch、改间隔（分钟，夹进 5..=1440）。
/// JS 侧是 `invoke('set_auto_fetch', { enabled, minutes })`。
#[tauri::command(async)]
pub fn set_auto_fetch(
    state: State<'_, DesktopState>,
    enabled: bool,
    minutes: u32,
) -> Result<AppSettingsView> {
    state.set_auto_fetch(enabled, minutes)
}
