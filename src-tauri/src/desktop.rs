//! 桌面外壳：托盘、关窗进托盘、全局快捷键呼出 / 隐藏主界面。
//!
//! 只做窗口层面的事，不碰任何 git 状态。

use crate::engine::app_settings::{self, AppSettings};
use crate::error::{GitError, Result};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::{PageLoadEvent, PageLoadPayload};
use tauri::{App, AppHandle, Manager, Runtime, Webview, Window, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

pub(crate) const MAIN_WINDOW: &str = "main";
/// 托盘图标的 id。`attention` 按它找回托盘，改图标和提示。
pub(crate) const TRAY_ID: &str = "main";
const MENU_SHOW: &str = "tray-show";
const MENU_QUIT: &str = "tray-quit";

/// 解析并校验一个快捷键字符串。
///
/// 放在这里而不在 `engine::app_settings`：它只服务 Tauri 全局快捷键插件的注册，
/// 引擎（jkk-core）不依赖 Tauri。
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

/// 运行期的设置状态。
///
/// `close_to_tray` 单独放在原子量里，**不能**和其余字段共用 `inner` 的锁：
/// 快捷键插件的 register/unregister 会把活儿派到主线程并阻塞等结果，
/// 而关窗事件就跑在主线程上。保存设置时若持锁注册快捷键，恰好撞上用户点 ×，
/// 主线程等锁、保存线程等主线程，两边一起卡死。
pub struct DesktopState {
    close_to_tray: AtomicBool,
    /// 设置框正在录快捷键。快捷键回调跑在主线程上，同样不能去碰 `inner` 的锁，所以也用原子量。
    recording_shortcut: AtomicBool,
    inner: Mutex<Inner>,
    path: PathBuf,
}

/// 按下呼出快捷键时主窗口的样子，判断切换方向用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowState {
    pub visible: bool,
    pub minimized: bool,
    pub focused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    Show,
    Hide,
}

/// 呼出快捷键是开关：窗口在前台就藏起来，其余情况（在托盘里、最小化、被别的窗口挡着）都呼出。
///
/// 只认「看得见、没最小化、有焦点」为在前台。被挡住时按快捷键是想看它，藏起来就反了；
/// 最小化时 Windows 仍可能报可见、有焦点，不能算。
///
/// 设置框录快捷键期间一律只呼出：用户重录同一个组合键时，系统会先把这次按键当成
/// 全局快捷键派过来，切换的话窗口会当场消失。
pub fn shortcut_action(window: WindowState, recording: bool) -> ShortcutAction {
    let in_front = window.visible && !window.minimized && window.focused;
    if in_front && !recording {
        ShortcutAction::Hide
    } else {
        ShortcutAction::Show
    }
}

struct Inner {
    settings: AppSettings,
    /// 当前真正注册在系统里的快捷键。启动时注册失败（被别的程序占了）则为 `None`。
    registered: Option<Shortcut>,
    /// 最近一次注册失败的原因，交给设置框显示。
    shortcut_error: Option<String>,
}

/// 交给前端的设置视图。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettingsView {
    pub close_to_tray: bool,
    /// 托盘图标没建出来时为 `false`：这时关窗只能直接退出，设置框要把那一项置灰，
    /// 否则用户勾上并保存后什么都不会发生。
    pub tray_available: bool,
    pub show_shortcut: Option<String>,
    /// 已保存的快捷键此刻没注册上的原因；`None` 表示正常（或快捷键已关闭）。
    pub shortcut_error: Option<String>,
    pub default_shortcut: String,
    pub svn_auto_follow: bool,
    pub auto_fetch: bool,
    pub auto_fetch_minutes: u32,
}

impl DesktopState {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // 锁中毒只说明另一次保存 panic 了，设置本身没有跨字段不变量，拿回内层值继续用
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 设置框开始 / 结束录快捷键时调用，见 `shortcut_action`。
    pub fn set_recording_shortcut(&self, recording: bool) {
        self.recording_shortcut.store(recording, Ordering::SeqCst);
    }

    pub fn view(&self) -> AppSettingsView {
        let inner = self.lock();
        view_of(&inner)
    }

    /// 应用新设置：先换快捷键，再落盘；任何一步失败都回到改动前的状态并报错。
    ///
    /// 新快捷键注册失败（多半是被别的程序占了）或写盘失败时，把旧的装回去，
    /// 磁盘上的设置保持不变——否则下次启动会去注册一个注定失败的快捷键，
    /// 或者设置框显示的是旧快捷键、实际生效的却是新的。
    pub fn apply<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        close_to_tray: bool,
        show_shortcut: Option<String>,
    ) -> Result<AppSettingsView> {
        let show_shortcut = show_shortcut
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let wanted = show_shortcut
            .as_deref()
            .map(validate_shortcut)
            .transpose()?;

        let mut inner = self.lock();
        let old = inner.registered;
        let changed = wanted != old;
        if changed {
            let gs = app.global_shortcut();
            if let Some(o) = old {
                // 注销失败就别往下换：旧的还挂在系统里，再注册新的会出现两个组合都能呼出，
                // 之后想换回旧的又会撞上 AlreadyRegistered
                gs.unregister(o)
                    .map_err(|e| GitError::new("settings", format!("注销原来的快捷键失败：{e}")))?;
                inner.registered = None;
            }
            if let Some(new) = wanted {
                if let Err(e) = gs.register(new) {
                    restore_old(app, &mut inner, old);
                    return Err(register_error(show_shortcut.as_deref().unwrap_or(""), e));
                }
                inner.registered = Some(new);
            }
        }

        let next = AppSettings {
            close_to_tray,
            show_shortcut,
            // 设置框的「保存」不管这几项，它们有自己的命令（`set_svn_auto_follow`、`set_auto_fetch`）
            ..inner.settings.clone()
        };
        if let Err(e) = app_settings::save_to(&self.path, &next) {
            if changed {
                if let Some(new) = wanted {
                    if let Err(e) = app.global_shortcut().unregister(new) {
                        log::warn!("回滚时注销新快捷键失败: {e}");
                    }
                }
                restore_old(app, &mut inner, old);
            }
            return Err(e);
        }
        inner.shortcut_error = None;
        inner.settings = next;
        self.close_to_tray.store(close_to_tray, Ordering::SeqCst);
        Ok(view_of(&inner))
    }

    /// SVN 自动跟进开着没有。`svn_follow_auto` 每次执行前读，关掉之后马上生效。
    pub fn svn_auto_follow(&self) -> bool {
        self.lock().settings.svn_auto_follow
    }

    /// 打开 / 关掉 SVN 自动跟进并落盘。写盘失败时内存里也不变，报错。
    ///
    /// 不并进 [`Self::apply`]：那一个要换全局快捷键，失败回滚的路径与这里无关，参数也不该跟着变。
    pub fn set_svn_auto_follow(&self, enabled: bool) -> Result<AppSettingsView> {
        let mut inner = self.lock();
        let next = AppSettings {
            svn_auto_follow: enabled,
            ..inner.settings.clone()
        };
        app_settings::save_to(&self.path, &next)?;
        inner.settings = next;
        Ok(view_of(&inner))
    }
}

impl DesktopState {
    /// 自动 Fetch 的间隔；关着时为 `None`。`auto_fetch` 每次检查都读，改了下一次检查就生效。
    pub fn auto_fetch_interval(&self) -> Option<std::time::Duration> {
        let inner = self.lock();
        inner.settings.auto_fetch.then(|| {
            std::time::Duration::from_secs(u64::from(inner.settings.auto_fetch_minutes) * 60)
        })
    }

    /// 打开 / 关掉自动 Fetch、改间隔并落盘。间隔夹进 5..=1440 分钟。写盘失败时内存里也不变，报错。
    pub fn set_auto_fetch(&self, enabled: bool, minutes: u32) -> Result<AppSettingsView> {
        let mut inner = self.lock();
        let next = AppSettings {
            auto_fetch: enabled,
            auto_fetch_minutes: app_settings::clamp_auto_fetch_minutes(minutes),
            ..inner.settings.clone()
        };
        app_settings::save_to(&self.path, &next)?;
        inner.settings = next;
        Ok(view_of(&inner))
    }
}

/// 把改动前**真正注册着**的快捷键装回去。
///
/// 启动时就没注册上的（`old` 为 None）不重试，原来的启动错误原样保留；
/// 否则会拿同一个注定失败的组合再试一次，误报「原来的也没能恢复」。
fn restore_old<R: Runtime>(app: &AppHandle<R>, inner: &mut Inner, old: Option<Shortcut>) {
    let restored = old.filter(|o| app.global_shortcut().register(*o).is_ok());
    inner.registered = restored;
    if old.is_some() && restored.is_none() {
        inner.shortcut_error = Some("原来的快捷键也没能恢复，当前没有生效的快捷键".to_string());
    }
}

fn view_of(inner: &Inner) -> AppSettingsView {
    AppSettingsView {
        close_to_tray: inner.settings.close_to_tray,
        tray_available: !TRAY_MISSING.load(Ordering::SeqCst),
        show_shortcut: inner.settings.show_shortcut.clone(),
        shortcut_error: inner.shortcut_error.clone(),
        default_shortcut: app_settings::DEFAULT_SHOW_SHORTCUT.to_string(),
        svn_auto_follow: inner.settings.svn_auto_follow,
        auto_fetch: inner.settings.auto_fetch,
        auto_fetch_minutes: inner.settings.auto_fetch_minutes,
    }
}

fn register_error(text: &str, e: impl std::fmt::Display) -> GitError {
    GitError::new(
        "settings",
        format!("快捷键「{text}」注册失败，可能已被其他程序占用：{e}"),
    )
}

/// 在 `setup` 里调用：读设置、装快捷键插件、注册快捷键、建托盘。
///
/// 这里的失败都不该让应用起不来：快捷键被占、托盘建不出来，主窗口照样能用。
pub fn setup(app: &mut App) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let path = app.path().app_config_dir()?.join("settings.json");
    let settings = app_settings::load_from(&path);

    app.handle().plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(|app, _shortcut, event| {
                // 只注册了一个快捷键，不用比对是哪个；只认按下，松开不再触发一次
                if event.state() == ShortcutState::Pressed {
                    toggle_main_window(app);
                }
            })
            .build(),
    )?;

    let mut registered = None;
    let mut shortcut_error = None;
    if let Some(text) = settings.show_shortcut.as_deref() {
        match validate_shortcut(text) {
            Ok(sc) => match app.global_shortcut().register(sc) {
                Ok(()) => registered = Some(sc),
                Err(e) => shortcut_error = Some(register_error(text, e).message),
            },
            Err(e) => shortcut_error = Some(e.message),
        }
    }
    if let Some(e) = &shortcut_error {
        log::warn!("{e}");
    }

    app.manage(DesktopState {
        close_to_tray: AtomicBool::new(settings.close_to_tray),
        recording_shortcut: AtomicBool::new(false),
        inner: Mutex::new(Inner {
            settings,
            registered,
            shortcut_error,
        }),
        path,
    });

    if let Err(e) = build_tray(app) {
        // 没有托盘时关窗还藏起来，用户就只能靠快捷键找回窗口了；干脆退回「关窗即退出」
        log::warn!("创建托盘失败，关窗将直接退出: {e}");
        app.state::<DesktopState>()
            .close_to_tray
            .store(false, Ordering::SeqCst);
        TRAY_MISSING.store(true, Ordering::SeqCst);
    }
    Ok(())
}

/// 托盘没建出来。之后用户在设置里重新打开「关窗进托盘」也不能生效，见 `on_window_event`。
static TRAY_MISSING: AtomicBool = AtomicBool::new(false);

fn build_tray(app: &App) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, MENU_SHOW, "显示主界面", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(crate::build_info::window_title())
        .menu(&menu)
        // 左键直接回到主界面，菜单留给右键
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            MENU_SHOW => show_main_window(app),
            MENU_QUIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// 窗口事件：关主窗口时按设置决定藏到托盘还是照常退出；主窗口失焦时补上欠着的那次任务栏闪烁
/// （`attention::on_blur`）。
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    if window.label() == MAIN_WINDOW && matches!(event, WindowEvent::Focused(false)) {
        crate::attention::on_blur(window.app_handle());
        return;
    }
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    if window.label() != MAIN_WINDOW || TRAY_MISSING.load(Ordering::SeqCst) {
        return;
    }
    let Some(state) = window.try_state::<DesktopState>() else {
        return;
    };
    if state.close_to_tray.load(Ordering::SeqCst) {
        api.prevent_close();
        if let Err(e) = window.hide() {
            log::warn!("隐藏主窗口失败: {e}");
        }
    }
}

/// 主窗口开始加载新页面时要不要清掉录快捷键标记。
///
/// 录到一半刷新页面（F5 / 开发时 HMR 整页重载），设置框的 cleanup 不会执行，
/// 标记会一直停在 true，之后快捷键就只呼出、再也不隐藏。只在 `Started` 清：
/// 那时旧页面已经没了，新页面还没来得及开始录。
pub fn resets_recording_on_page_load(label: &str, event: PageLoadEvent) -> bool {
    label == MAIN_WINDOW && event == PageLoadEvent::Started
}

/// 页面加载钩子，见 `resets_recording_on_page_load`。同一时刻也撤掉提醒：新页面的汇总从头开始，
/// 后端不清的话角标再也撤不掉（`attention::on_page_reload`）。
pub fn on_page_load<R: Runtime>(webview: &Webview<R>, payload: &PageLoadPayload<'_>) {
    if !resets_recording_on_page_load(webview.label(), payload.event()) {
        return;
    }
    if let Some(state) = webview.try_state::<DesktopState>() {
        state.set_recording_shortcut(false);
    }
    crate::attention::on_page_reload(webview.app_handle());
}

/// 呼出快捷键：在前台就藏起来，否则呼出。规则见 `shortcut_action`。
fn toggle_main_window<R: Runtime>(app: &AppHandle<R>) {
    let Some(w) = app.get_webview_window(MAIN_WINDOW) else {
        return;
    };
    // 读不到状态时当作不在前台：宁可多呼出一次，也不能把用户正要找的窗口藏掉
    let window = WindowState {
        visible: w.is_visible().unwrap_or(false),
        minimized: w.is_minimized().unwrap_or(true),
        focused: w.is_focused().unwrap_or(false),
    };
    let recording = app
        .try_state::<DesktopState>()
        .is_some_and(|s| s.recording_shortcut.load(Ordering::SeqCst));
    match shortcut_action(window, recording) {
        ShortcutAction::Hide => {
            // 藏到托盘而不是最小化，和关窗进托盘一致；快捷键注册着，总能再按回来
            if let Err(e) = w.hide() {
                log::warn!("隐藏主窗口失败: {e}");
            }
        }
        ShortcutAction::Show => show_main_window(app),
    }
}

pub fn show_main_window<R: Runtime>(app: &AppHandle<R>) {
    let Some(w) = app.get_webview_window(MAIN_WINDOW) else {
        return;
    };
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_focus();
    // 藏到托盘时任务栏按钮被销毁，重新显示后是新的按钮，角标要再挂一次
    crate::attention::on_show(app);
}
