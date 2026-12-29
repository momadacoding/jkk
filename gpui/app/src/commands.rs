//! 自定义命令：用 VS Code、终端等打开当前仓库。和正式版共用一份 `customCommands.json`。

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::custom_config::{self, CustomCommand};
use jkk_core::engine::launcher;
use jkk_core::error::GitError;
use jkk_view::shell::custom::{plan, Context as Place};

use crate::icons::icon;
use crate::{prefs_file, theme, JkkWindow, Load, Notice};

/// 顶栏上直接摆几个，其余收在箭头里
const SHOWN: usize = 2;

#[derive(Default)]
pub struct Commands {
    pub list: Vec<CustomCommand>,
    /// 配置读不出来的原因，多半是手写时漏了逗号
    pub error: Option<String>,
}

impl Commands {
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let work = cx.background_executor().spawn(async {
            let path = config()?;
            custom_config::load_from(&path)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(mut list) => {
                        for c in &mut list {
                            c.label = label(c);
                        }
                        *this = Commands { list, error: None };
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn config() -> Result<PathBuf, GitError> {
    prefs_file::custom_commands()
        .ok_or_else(|| GitError::new("custom_config", "找不到放配置的目录"))
}

/// 用系统默认的程序打开配置文件；还没有就先写一份默认的。在后台线程调用。
pub fn edit_config() -> Result<(), GitError> {
    let path = config()?;
    // 解析不了也照样打开：正要去改的就是它
    if !path.exists() {
        custom_config::load_from(&path)?;
    }
    launcher::open_in_default_app(&path.to_string_lossy())
}

/// 默认的几条名字是英文，按设计稿写中文。用户自己起的名字不动。
fn label(command: &CustomCommand) -> String {
    match (command.id.as_str(), command.label.as_str()) {
        ("terminal", "Terminal") => "终端".to_string(),
        ("explorer", "Explorer") => "资源管理器".to_string(),
        ("files", "Files") => "文件管理器".to_string(),
        (_, label) => label.to_string(),
    }
}

fn picture(command: &CustomCommand) -> IconName {
    match command.id.as_str() {
        "vscode" => IconName::Code,
        "terminal" => IconName::SquareTerminal,
        "explorer" | "finder" | "files" => IconName::FolderOpen,
        _ => IconName::ExternalLink,
    }
}

impl JkkWindow {
    pub fn run_command(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(command) = self.commands.read(cx).list.get(ix).cloned() else {
            return;
        };
        let Some(worktree) = self.repo_path() else {
            return;
        };
        let head = match &self.load {
            Load::Loaded(model) => model.head_commit.clone().unwrap_or_default(),
            _ => String::new(),
        };
        let branch = self.sidebar.read(cx).head();
        let plan = plan(
            &command,
            &Place {
                worktree: &worktree,
                branch: branch.as_deref().unwrap_or("HEAD"),
                head: &head,
            },
        );
        let work = cx.background_executor().spawn(async move {
            launcher::spawn_detached(&plan.program, &plan.args, plan.cwd.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let Err(e) = work.await else { return };
            let _ = this.update(cx, |this, cx| {
                let text = format!("没能打开 {}：{}", command.label, e.message);
                this.notice = Some(Notice::error(text));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn edit_commands(&mut self, cx: &mut Context<Self>) {
        let work = cx.background_executor().spawn(async { edit_config() });
        cx.spawn(async move |this, cx| {
            let Err(e) = work.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.notice = Some(Notice::error(format!("没能打开命令配置：{}", e.message)));
                cx.notify();
            });
        })
        .detach();
    }

    /// 顶栏右边：用外部程序打开这个仓库。
    pub fn command_buttons(&self, cx: &mut Context<Self>) -> Div {
        let commands = self.commands.read(cx);
        let buttons = commands.list.iter().take(SHOWN).enumerate().map(|(ix, c)| {
            let tip = SharedString::from(format!("{} {}", c.program, c.args.join(" ")));
            div()
                .id(("command", ix))
                .flex_none()
                .h(px(32.))
                .px(px(9.))
                .flex()
                .items_center()
                .gap(px(7.))
                .rounded(px(7.))
                .cursor_pointer()
                .text_color(rgb(theme::MID))
                .hover(|s| s.bg(rgba(theme::HOVER_BG)).text_color(rgb(theme::FG)))
                .child(icon(picture(c), 15.))
                .child(div().max_w(px(120.)).truncate().child(c.label.clone()))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.run_command(ix, cx)))
        });
        let rest: Vec<(usize, String)> = commands
            .list
            .iter()
            .enumerate()
            .skip(SHOWN)
            .map(|(ix, c)| (ix, c.label.clone()))
            .collect();
        let error = commands.error.clone();
        let color = if error.is_some() {
            theme::WARN
        } else {
            theme::META
        };
        let this = cx.weak_entity();
        let store = self.commands.clone();
        let more = gpui_kit::component::button::Button::new("commands-more")
            .icon(icon(IconName::ChevronDown, 13.).text_color(rgb(color)))
            .tooltip(match error {
                Some(e) => format!("自定义命令读取失败：{e}"),
                None => "其他自定义命令".to_string(),
            })
            .map(|b| {
                use gpui_kit::component::button::ButtonVariants as _;
                b.ghost()
            })
            .dropdown_menu(move |mut menu, _, _| {
                for (ix, label) in rest.clone() {
                    let this = this.clone();
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.run_command(ix, cx));
                    }));
                }
                if !rest.is_empty() {
                    menu = menu.separator();
                }
                let (this, store) = (this.clone(), store.clone());
                menu.item(PopupMenuItem::new("编辑命令…").on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.edit_commands(cx));
                }))
                .item(
                    PopupMenuItem::new("改完后重新读取").on_click(move |_, _, cx| {
                        store.update(cx, |store, cx| store.reload(cx));
                    }),
                )
            });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .children(buttons)
            .child(more)
    }
}
