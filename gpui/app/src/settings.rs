//! 设置框。存在与正式版共用的 `settings.json` 里。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::app_settings::{
    self, AppSettings, AUTO_FETCH_MAX_MINUTES, AUTO_FETCH_MIN_MINUTES,
};
use jkk_core::error::GitError;

use jkk_view::desktop::shortcut::{self, Pressed};

use crate::commands::{self, Commands};
use crate::desktop::Desktop;
use crate::{external, prefs_file, theme};

struct Settings {
    /// 框打开时存着的
    opened: AppSettings,
    close_to_tray: bool,
    shortcut: Option<String>,
    /// 正在录快捷键：按键都归录制，包括 Esc 和 Enter
    recording: Option<Subscription>,
    /// 录的时候按了不能用的键
    refused: Option<&'static str>,
    auto_fetch: bool,
    svn_auto_follow: bool,
    minutes: Entity<InputState>,
    commands: Entity<Commands>,
    problem: Option<String>,
}

/// 间隔填得对不对。
fn parse_minutes(text: &str) -> Option<u32> {
    let n: u32 = text.trim().parse().ok()?;
    (AUTO_FETCH_MIN_MINUTES..=AUTO_FETCH_MAX_MINUTES)
        .contains(&n)
        .then_some(n)
}

/// 只写人在框里改过的几项，其余用现在存着的 `disk`：框开着时正式版可能改过。
fn merged(opened: &AppSettings, edited: AppSettings, disk: AppSettings) -> AppSettings {
    fn pick<T: PartialEq>(opened: &T, edited: T, disk: T) -> T {
        if edited == *opened {
            disk
        } else {
            edited
        }
    }
    AppSettings {
        close_to_tray: pick(
            &opened.close_to_tray,
            edited.close_to_tray,
            disk.close_to_tray,
        ),
        show_shortcut: pick(
            &opened.show_shortcut,
            edited.show_shortcut,
            disk.show_shortcut,
        ),
        svn_auto_follow: pick(
            &opened.svn_auto_follow,
            edited.svn_auto_follow,
            disk.svn_auto_follow,
        ),
        auto_fetch: pick(&opened.auto_fetch, edited.auto_fetch, disk.auto_fetch),
        auto_fetch_minutes: pick(
            &opened.auto_fetch_minutes,
            edited.auto_fetch_minutes,
            disk.auto_fetch_minutes,
        ),
    }
}

pub fn open(commands: Entity<Commands>, window: &mut Window, cx: &mut App) {
    let current = prefs_file::settings()
        .map(|p| app_settings::load_from(&p))
        .unwrap_or_default();
    let view = cx.new(|cx| {
        let minutes = cx.new(|cx| InputState::new(window, cx));
        minutes.update(cx, |s, cx| {
            s.set_value(current.auto_fetch_minutes.to_string(), window, cx);
        });
        cx.subscribe(&minutes, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        // 录到一半关了框，快捷键要恢复成能藏窗口
        cx.on_release(|_, cx| set_recording(false, cx)).detach();
        Settings {
            opened: current.clone(),
            close_to_tray: current.close_to_tray,
            shortcut: current.show_shortcut.clone(),
            recording: None,
            refused: None,
            auto_fetch: current.auto_fetch,
            svn_auto_follow: current.svn_auto_follow,
            minutes,
            commands,
            problem: None,
        }
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let (by_key, by_button) = (view.clone(), view.clone());
        dialog
            .width(px(540.))
            .title("设置")
            // 改到一半点到框外不该丢掉
            .overlay_closable(false)
            .child(view.clone())
            .on_ok(move |_, window, cx| {
                save(&by_key, window, cx);
                // 存好时自己关过了；再让控件关一次会关到下面那个框
                false
            })
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("settings-cancel")
                            .label("取消")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("settings-save")
                            .label("保存")
                            .primary()
                            .on_click(move |_, window, cx| save(&by_button, window, cx)),
                    ),
            )
    });
}

/// 每次保存都设一遍，开着的仓库据此重看。
pub struct Saved;

impl Global for Saved {}

fn save(view: &Entity<Settings>, window: &mut Window, cx: &mut App) {
    let saved = view.update(cx, |this, cx| {
        this.stop_recording(cx);
        let minutes = parse_minutes(&this.minutes.read(cx).value());
        if this.auto_fetch && minutes.is_none() {
            // 输入框下面已经写着怎么填
            return false;
        }
        let result = prefs_file::settings()
            .ok_or_else(|| GitError::new("settings", "找不到放配置的目录"))
            .and_then(|path| {
                let disk = app_settings::load_from(&path);
                let stored = disk.show_shortcut.clone();
                let edited = AppSettings {
                    close_to_tray: this.close_to_tray,
                    show_shortcut: this.shortcut.clone(),
                    svn_auto_follow: this.svn_auto_follow,
                    auto_fetch: this.auto_fetch,
                    // 关着时不校验，也不丢掉原来的间隔
                    auto_fetch_minutes: minutes.unwrap_or(this.opened.auto_fetch_minutes),
                };
                let new = merged(&this.opened, edited, disk);
                let save = || app_settings::save_to(&path, &new).map_err(|e| e.message);
                let saved = if cx.has_global::<Desktop>() {
                    let shortcut = new.show_shortcut.as_deref();
                    cx.global_mut::<Desktop>()
                        .change(shortcut, stored.as_deref(), save)
                } else {
                    save()
                };
                saved.map_err(|e| GitError::new("settings", e))
            });
        this.problem = result.err().map(|e| format!("没有保存：{}", e.message));
        cx.notify();
        this.problem.is_none()
    });
    if saved {
        cx.set_global(Saved);
        window.close_dialog(cx);
    }
}

fn set_recording(on: bool, cx: &mut App) {
    if cx.has_global::<Desktop>() {
        cx.global_mut::<Desktop>().recording = on;
    }
}

impl Settings {
    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        set_recording(false, cx);
        cx.notify();
    }

    fn record(&mut self, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        self.refused = None;
        self.recording = Some(cx.intercept_keystrokes(move |event, _, cx| {
            let key = event.keystroke.clone();
            let _ = this.update(cx, |this, cx| this.recorded(&key, cx));
            cx.stop_propagation();
        }));
        set_recording(true, cx);
        cx.notify();
    }

    fn recorded(&mut self, key: &Keystroke, cx: &mut Context<Self>) {
        let m = &key.modifiers;
        if key.key == "escape" && !m.modified() {
            self.refused = None;
            return self.stop_recording(cx);
        }
        let desktop = cx.try_global::<Desktop>();
        let pressed = Pressed {
            key: key.key.clone(),
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift,
            win: m.platform,
            alt_gr: desktop.is_some_and(Desktop::alt_gr),
        };
        match shortcut::capture(&pressed) {
            Ok(text) => {
                self.shortcut = Some(text);
                self.refused = None;
                self.stop_recording(cx);
            }
            // 接着录，换一个键就行
            Err(why) => {
                self.refused = Some(why);
                cx.notify();
            }
        }
    }

    /// 只有 Windows 上有；别的平台上整块不显示。
    fn desktop(&self, cx: &mut Context<Self>) -> Option<[Div; 2]> {
        let desktop = cx.try_global::<Desktop>()?;
        let tray = desktop.has_tray();
        let problem = desktop.problem().map(str::to_string);
        let close = section("关闭窗口")
            .child(
                Checkbox::new("close-to-tray")
                    .label("点关闭按钮时藏到托盘，后台继续运行")
                    .checked(self.close_to_tray && tray)
                    .disabled(!tray)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.close_to_tray = *on;
                        cx.notify();
                    })),
            )
            .child(hint(match (tray, self.close_to_tray) {
                (false, _) => "托盘图标没能建出来，点关闭按钮只能直接退出。",
                (true, true) => "单击托盘图标回到主界面。要彻底退出，右键托盘图标选「退出」。",
                (true, false) => "点关闭按钮会直接退出。",
            }));

        let recording = self.recording.is_some();
        let on = self.shortcut.is_some();
        let label = if recording {
            "请按下组合键…".to_string()
        } else {
            shortcut::display(self.shortcut.as_deref())
        };
        // 改过了就不再说原来那个为什么没生效
        let saved = prefs_file::settings().map(|p| app_settings::load_from(&p).show_shortcut);
        let problem = problem.filter(|_| saved.is_some_and(|s| s == self.shortcut));
        let (text, wrong) = match (self.refused, problem) {
            (Some(why), _) => (why.to_string(), true),
            (None, Some(why)) if !recording => (why, true),
            _ if recording => ("按 Esc 取消。".to_string(), false),
            _ => (
                "窗口在前台时再按一次就藏起来。必须带 Ctrl、Alt 或 Win。".to_string(),
                false,
            ),
        };
        let default = app_settings::DEFAULT_SHOW_SHORTCUT;
        let keys = section("全局快捷键")
            .child(
                Checkbox::new("shortcut-on")
                    .label("在任何程序里按快捷键呼出主界面")
                    .checked(on)
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        this.shortcut = on.then(|| default.to_string());
                        this.refused = None;
                        this.stop_recording(cx);
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::new("record-shortcut")
                            .small()
                            .label(label)
                            .disabled(!on)
                            .on_click(cx.listener(|this, _, _, cx| this.record(cx))),
                    )
                    .when(
                        self.shortcut.as_deref().is_some_and(|s| s != default),
                        |d| {
                            let label = format!("恢复成 {}", shortcut::display(Some(default)));
                            d.child(
                                Button::new("default-shortcut")
                                    .small()
                                    .ghost()
                                    .label(label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.shortcut = Some(default.to_string());
                                        this.refused = None;
                                        this.stop_recording(cx);
                                    })),
                            )
                        },
                    ),
            )
            .child(hint(text).when(wrong, |d| d.text_color(rgb(theme::ERROR))));
        Some([close, keys])
    }

    fn open_file(&mut self, open: fn() -> Result<(), GitError>, cx: &mut Context<Self>) {
        let work = cx.background_executor().spawn(async move { open() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.problem = result.err().map(|e| format!("没能打开：{}", e.message));
                cx.notify();
            });
        })
        .detach();
    }
}

fn section(title: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
}

fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(rgb(theme::META))
        .child(text.into())
}

impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.auto_fetch;
        let wrong = on && parse_minutes(&self.minutes.read(cx).value()).is_none();
        let fetch_hint = if wrong {
            format!("间隔填 {AUTO_FETCH_MIN_MINUTES} 到 {AUTO_FETCH_MAX_MINUTES} 之间的整数。")
        } else if on {
            "只更新远程分支，不合并，也不改工作区。要输入密码的远程会直接跳过。".to_string()
        } else {
            "关掉后，只有点 Fetch 才会更新远程分支。".to_string()
        };
        let broken = self.commands.read(cx).error.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(22.))
            .text_size(px(13.))
            .children(self.desktop(cx).into_iter().flatten())
            .child(
                section("远程")
                    .child(
                        Checkbox::new("auto-fetch")
                            .label("打开着的仓库在后台自动 Fetch")
                            .checked(on)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.auto_fetch = *on;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child("每")
                            .child(
                                div()
                                    .w(px(72.))
                                    .child(Input::new(&self.minutes).small().disabled(!on)),
                            )
                            .child("分钟一次"),
                    )
                    .child(hint(fetch_hint).when(wrong, |d| d.text_color(rgb(theme::ERROR)))),
            )
            .child(
                section("SVN")
                    .child(
                        Checkbox::new("svn-auto-follow")
                            .label("SVN 侧有新内容时自动跟进")
                            .checked(self.svn_auto_follow)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.svn_auto_follow = *on;
                                cx.notify();
                            })),
                    )
                    .child(hint(
                        "在 TortoiseSVN 里更新或提交之后，自动把你的提交接到新内容上。不改工作目录里的文件；有冲突或拿不准时不做，留给你点「跟进」。",
                    )),
            )
            .child(
                section("用外部程序打开")
                    .child(hint(
                        "顶栏的 VS Code、终端等按钮。前两条直接摆在顶栏，其余在箭头里。",
                    ))
                    .children(broken.map(|e| hint(e).text_color(rgb(theme::ERROR))))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                Button::new("edit-commands")
                                    .small()
                                    .label("编辑命令…")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_file(commands::edit_config, cx);
                                    })),
                            )
                            .child(
                                Button::new("reload-commands")
                                    .small()
                                    .label("改完后重新读取")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.commands.update(cx, |c, cx| c.reload(cx));
                                    })),
                            ),
                    ),
            )
            .child(
                section("对比和合并工具")
                    .child(hint("解冲突时用哪个外部工具。"))
                    .child(
                        div().flex().child(
                            Button::new("edit-tools")
                                .small()
                                .label("编辑外部工具…")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_file(external::edit_config, cx)
                                })),
                        ),
                    ),
            )
            .children(
                self.problem
                    .clone()
                    .map(|e| hint(e).text_color(rgb(theme::ERROR))),
            )
    }
}

#[cfg(test)]
mod tests {
    // 通配会把 gpui 的 `test` 宏带进来，盖住标准的 `#[test]`
    use super::{merged, parse_minutes, AppSettings};

    #[test]
    fn minutes_outside_the_range_are_refused() {
        assert_eq!(parse_minutes(" 30 "), Some(30));
        for text in ["", "4", "1441", "-5", "5.5", "三十"] {
            assert_eq!(parse_minutes(text), None, "{text}");
        }
    }
    #[test]
    fn what_the_other_version_changed_meanwhile_is_kept() {
        let opened = AppSettings::default();
        let disk = AppSettings {
            close_to_tray: !opened.close_to_tray,
            show_shortcut: Some("Ctrl+F9".into()),
            auto_fetch_minutes: 45,
            ..opened.clone()
        };
        let edited = AppSettings {
            auto_fetch: !opened.auto_fetch,
            auto_fetch_minutes: 20,
            ..opened.clone()
        };
        let want = AppSettings {
            auto_fetch: !opened.auto_fetch,
            auto_fetch_minutes: 20,
            ..disk.clone()
        };
        assert_eq!(merged(&opened, edited, disk), want);
    }
}
