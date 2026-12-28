//! 一个文件的右键菜单里各处都一样的几项：文件历史、Blame、在文件管理器中打开、外部对比。
//!
//! 菜单只说要做什么，由主窗口统一去做（`JkkWindow::on_file`）。

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use jkk_core::engine::external_diff::DiffTarget;
use jkk_core::engine::reveal;
use jkk_core::error::GitError;
use jkk_view::changes::merge_tool::{exit_problem, tools_for, Job};
use jkk_view::history::{Tab, Target};

use crate::{external, JkkWindow, Notice};

/// 要对一个文件做的事。
#[derive(Clone)]
pub enum FileAsk {
    /// 在文件管理器里定位；值是仓库里的相对路径
    Show(String),
    History(Target),
    Compare {
        tool: String,
        target: DiffTarget,
    },
    EditTools,
}

pub enum Tools {
    None,
    /// 不能对比，只留打开配置的那一项：冲突文件的合并在它自己那几项里
    EditOnly,
    Diff(DiffTarget),
}

pub struct FileMenu {
    pub path: String,
    /// 看不了历史时是原因；None 是这里不给这两项（选中的是目录）
    pub history: Option<Result<Target, &'static str>>,
    pub tools: Tools,
}

impl FileMenu {
    pub fn fill(
        self,
        mut menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
        send: impl Fn(FileAsk, &mut App) + 'static,
    ) -> PopupMenu {
        let send = Rc::new(send);
        let item = |label: String, ask: FileAsk| {
            let send = send.clone();
            PopupMenuItem::new(label).on_click(move |_, _, cx| send(ask.clone(), cx))
        };
        if let Some(history) = self.history {
            for (name, tab) in [("文件历史", Tab::History), ("Blame", Tab::Blame)] {
                menu = menu.item(match &history {
                    Ok(target) => item(name.into(), FileAsk::History(target.clone().on(tab))),
                    Err(why) => PopupMenuItem::new(format!("{name}（{why}）")).disabled(true),
                });
            }
            menu = menu.separator();
        }
        let show = FileAsk::Show(self.path.clone());
        menu = menu.item(item("在文件管理器中打开".into(), show));
        if let Tools::Diff(target) = &self.tools {
            // 打开菜单时现读，刚改过的配置马上用得上。读不出来就只留下面打开配置的那一项
            let config = external::read_tools().ok();
            let tools = config
                .as_ref()
                .map(|c| tools_for(c, target.file(), Job::Diff));
            let (first, others) = tools.unwrap_or_default();
            let ask = |id: &str| FileAsk::Compare {
                tool: id.to_string(),
                target: target.clone(),
            };
            if let Some(tool) = first {
                menu = menu.item(item(format!("在 {} 中对比", tool.label), ask(&tool.id)));
            }
            if !others.is_empty() {
                let others: Vec<_> = others
                    .iter()
                    .map(|t| (t.label.clone(), ask(&t.id)))
                    .collect();
                let send = send.clone();
                menu = menu.submenu("用其他工具对比", window, cx, move |menu, _, _| {
                    others.iter().fold(menu, |menu, (label, ask)| {
                        let (send, ask) = (send.clone(), ask.clone());
                        menu.item(
                            PopupMenuItem::new(label.clone())
                                .on_click(move |_, _, cx| send(ask.clone(), cx)),
                        )
                    })
                });
            }
        }
        if !matches!(self.tools, Tools::None) {
            menu = menu.item(item("编辑外部工具配置…".into(), FileAsk::EditTools));
        }
        menu
    }
}

impl JkkWindow {
    pub fn on_file(&mut self, ask: &FileAsk, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path() else { return };
        self.drop_passing_notice(cx);
        match ask.clone() {
            FileAsk::History(target) => self.open_history(target, cx),
            FileAsk::Show(path) => self.quietly("没能打开文件管理器", cx, move || {
                reveal::reveal_in_file_manager(&repo, &path)
            }),
            FileAsk::EditTools => self.quietly("没能打开配置", cx, external::edit_config),
            FileAsk::Compare { tool, target } => self.compare(repo, tool, target, cx),
        }
    }

    /// 在后台做一件别的程序的事，没做成才说一声。
    fn quietly(
        &mut self,
        failed: &'static str,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> Result<(), GitError> + Send + 'static,
    ) {
        let work = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            let Err(e) = work.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.notice = Some(Notice::error(format!("{failed}：{}", e.message)));
                cx.notify();
            });
        })
        .detach();
    }

    fn compare(&mut self, repo: String, tool: String, target: DiffTarget, cx: &mut Context<Self>) {
        let opened = self.opened;
        let file = target.file().to_string();
        let exit = Arc::new(external::Exit::default());
        let work = cx.background_executor().spawn({
            let exit = exit.clone();
            async move { external::compare(&repo, &tool, &target, exit) }
        });
        cx.spawn(async move |this, cx| {
            let problem = match work.await {
                Ok(()) => exit_problem(&exit.wait().await),
                Err(e) => Some(e.message),
            };
            let Some(problem) = problem else { return };
            let _ = this.update(cx, |this, cx| {
                // 已经换了仓库：说的是哪个文件看不明白
                if this.opened == opened {
                    this.notice = Some(Notice::error(format!("对比 {file}：{problem}")));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
