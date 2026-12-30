//! 设置框。存在与正式版共用的 `settings.json` 里；这个窗口还没有的功能（托盘、全局快捷键）
//! 不在这里改，原来的值原样留着。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::app_settings::{
    self, AppSettings, AUTO_FETCH_MAX_MINUTES, AUTO_FETCH_MIN_MINUTES,
};
use jkk_core::error::GitError;

use crate::commands::{self, Commands};
use crate::{external, prefs_file, theme};

struct Settings {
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

/// 只改这里管的几项。
fn changed(
    old: AppSettings,
    auto_fetch: bool,
    minutes: Option<u32>,
    svn_auto_follow: bool,
) -> AppSettings {
    AppSettings {
        auto_fetch,
        svn_auto_follow,
        // 关着时不校验，也不丢掉原来的间隔
        auto_fetch_minutes: minutes.unwrap_or(old.auto_fetch_minutes),
        ..old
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
        Settings {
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
        let minutes = parse_minutes(&this.minutes.read(cx).value());
        if this.auto_fetch && minutes.is_none() {
            // 输入框下面已经写着怎么填
            return false;
        }
        let result = prefs_file::settings()
            .ok_or_else(|| GitError::new("settings", "找不到放配置的目录"))
            .and_then(|path| {
                // 存之前重读：框开着时正式版可能改过别的项
                let old = app_settings::load_from(&path);
                let new = changed(old, this.auto_fetch, minutes, this.svn_auto_follow);
                app_settings::save_to(&path, &new)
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

impl Settings {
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
            .child(hint(
                "关窗进托盘和全局快捷键，这一版还没有。正式版里设的值不受影响。",
            ))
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
    use super::{changed, parse_minutes, AppSettings};

    #[test]
    fn minutes_outside_the_range_are_refused() {
        assert_eq!(parse_minutes(" 30 "), Some(30));
        for text in ["", "4", "1441", "-5", "5.5", "三十"] {
            assert_eq!(parse_minutes(text), None, "{text}");
        }
    }

    #[test]
    fn saving_leaves_the_settings_of_the_other_version_alone() {
        let old = AppSettings {
            close_to_tray: false,
            show_shortcut: None,
            svn_auto_follow: false,
            auto_fetch: true,
            auto_fetch_minutes: 45,
        };
        let new = changed(old.clone(), false, None, true);
        assert_eq!(
            new,
            AppSettings {
                auto_fetch: false,
                svn_auto_follow: true,
                ..old
            }
        );
    }
}
