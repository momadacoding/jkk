//! 顶部工具栏：打开仓库、Fetch / Pull / Push / Stash、正在做什么，以及后台自动 Fetch。

use std::time::Duration;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::auto_fetch::Outcome;
use jkk_core::engine::{remote, upstream};
use jkk_core::error::GitError;
use jkk_view::commit::detail::workdir_label;
use jkk_view::graph::workdir::WORKDIR_ID;
use jkk_view::remote::auto_fetch::auto_fetch_note;
use jkk_view::remote::toolbar::{self, ToolbarAction};

use crate::ops::Op;
use crate::{prefs_file, theme, JkkWindow, Load, Notice};

/// 多久问一次要不要自动 Fetch。到没到期由引擎判断。
const TICK: Duration = Duration::from_secs(60);
/// 引擎说别的仓库正在自动 Fetch 时，多久再问。
const BUSY_RETRY: Duration = Duration::from_secs(5);

impl JkkWindow {
    pub fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let repo_text: SharedString = match &self.repo {
            Some(p) => p.display().to_string().into(),
            None => "未打开仓库".into(),
        };
        let note = self
            .auto_fetch
            .as_ref()
            .and_then(|s| auto_fetch_note(s, &self.tz));
        let repo_tip = SharedString::from(match note {
            Some(note) => format!("{repo_text}\n{note}"),
            None => repo_text.to_string(),
        });
        let problem = match &self.refresh_error {
            Some(e) => Some(format!("刷新失败，显示的是之前的内容：{e}")),
            None => self.watch_problem.clone(),
        };
        div()
            .h(px(36.))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .bg(rgb(theme::TOOLBAR_BG))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .id("open-repo")
                    .px_3()
                    .py_1()
                    .rounded_sm()
                    .bg(rgb(0x3a3d41))
                    .hover(|s| s.bg(rgb(0x45494e)))
                    .cursor_pointer()
                    .child("打开…")
                    .on_click(cx.listener(|this, _, window, cx| this.prompt_open(window, cx))),
            )
            .children(self.sync_buttons(cx))
            .child(
                div()
                    .id("repo-path")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(theme::META))
                    .child(repo_text)
                    .tooltip(move |window, cx| Tooltip::new(repo_tip.clone()).build(window, cx)),
            )
            .children(self.doing().map(|text| {
                div()
                    .flex_none()
                    .max_w(relative(0.4))
                    .truncate()
                    .text_color(rgb(theme::META))
                    .child(text)
            }))
            .children(self.stop_button(cx))
            // 停在没有提交的分支上时，图里没有工作区那一行，从这里进
            .when(matches!(self.load, Load::Loaded(_)), |d| {
                d.child(
                    div()
                        .id("open-local")
                        .flex_none()
                        .px_3()
                        .py_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(rgb(theme::WORKDIR))
                        .bg(rgb(0x3a3d41))
                        .hover(|s| s.bg(rgb(0x45494e)))
                        .child(workdir_label(self.local.read(cx).count()))
                        .on_click(cx.listener(|this, _, _, cx| this.pick(WORKDIR_ID, cx))),
                )
            })
            .children(problem.map(|text| {
                let text = SharedString::from(text);
                let tip = text.clone();
                div()
                    .id("problem")
                    .flex_shrink(1.)
                    .min_w_0()
                    .max_w(relative(0.6))
                    .truncate()
                    .text_color(rgb(theme::ERROR))
                    .child(text)
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            }))
    }

    fn sync_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let sidebar = self.sidebar.read(cx);
        let (Load::Loaded(_), Some(caps)) = (&self.load, sidebar.capabilities()) else {
            return Vec::new();
        };
        let (ahead, behind) = sidebar.ahead_behind();
        let syncing = self.checking || self.syncing().is_some();
        let writing = self.local.read(cx).busy();
        toolbar::visible(&caps)
            .into_iter()
            .map(|action| {
                // Fetch 和 Push 不碰工作区，正在暂存、提交时也能点
                let off = syncing
                    || (writing && matches!(action, ToolbarAction::Pull | ToolbarAction::Stash));
                div()
                    .id(action.label())
                    .flex_none()
                    .flex()
                    .justify_center()
                    .gap(px(4.))
                    .px_3()
                    .py_1()
                    .rounded_sm()
                    // 数字出现、消失时后面的按钮不能挪位：双击 Pull 的第二下会落到 Push 上
                    .when(
                        matches!(action, ToolbarAction::Pull | ToolbarAction::Push),
                        |d| d.min_w(px(88.)),
                    )
                    .child(action.label())
                    .children(action.badge(ahead, behind).map(|n| {
                        div()
                            .text_color(rgb(if off { theme::META } else { theme::WORKDIR }))
                            .child(n)
                    }))
                    .tooltip(move |window, cx| Tooltip::new(action.tooltip()).build(window, cx))
                    .map(|d| {
                        if off {
                            // 底色淡一档：还看得出是按钮，也看得出现在点不了
                            return d.bg(rgb(0x2d2f31)).text_color(rgb(theme::META));
                        }
                        d.cursor_pointer()
                            .bg(rgb(0x3a3d41))
                            .hover(|s| s.bg(rgb(0x45494e)))
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                this.on_toolbar(action, event.modifiers().control, window, cx);
                            }))
                    })
                    .into_any_element()
            })
            .collect()
    }

    fn on_toolbar(
        &mut self,
        action: ToolbarAction,
        ctrl: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ToolbarAction::Fetch => self.start(Op::Fetch { all: ctrl }, cx),
            ToolbarAction::Pull => self.start_merge(Op::Pull { rebase: ctrl }, window, cx),
            ToolbarAction::Stash => self.start(Op::StashPush { untracked: !ctrl }, cx),
            ToolbarAction::Push => match self.sidebar.read(cx).head() {
                None => {
                    let text = "现在不在任何分支上，没有可以推送的分支";
                    self.notice = Some(Notice::passing(text));
                    cx.notify();
                }
                Some(_) if ctrl => self.ask_force_push(window, cx),
                Some(branch) => {
                    let force = false;
                    self.start(Op::Push { branch, force }, cx);
                }
            },
        }
    }

    /// 先读上游和落后几个，再问。读的和界面上画的可能差一次刷新。
    fn ask_force_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path() else { return };
        if self.checking {
            return;
        }
        self.checking = true;
        cx.notify();
        let opened = self.opened;
        let work = cx.background_executor().spawn(async move {
            let info = upstream::read(&path)?;
            remote::check_force_push_target(&path, &info.branch)?;
            Ok::<_, GitError>(info)
        });
        cx.spawn_in(window, async move |this, cx| {
            let info = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.opened != opened {
                    return;
                }
                this.checking = false;
                cx.notify();
                match info {
                    // 等的时候开了别的框：不盖上去
                    Ok(_) if window.has_active_dialog(cx) => {}
                    Ok(info) => {
                        let (confirm, branch) = (toolbar::force_push(&info), info.branch);
                        let force = true;
                        this.ask_first(confirm, Op::Push { branch, force }, window, cx);
                    }
                    Err(e) => {
                        this.notice = Some(Notice::error(format!("没有强制推送：{}", e.message)));
                    }
                }
            });
        })
        .detach();
    }

    /// 只在连远程的三个跑着时出现。放在路径右边：出现、消失都不挪动左边的按钮。
    fn stop_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let stopping = self.syncing()?;
        let button = div()
            .id("stop-sync")
            .flex_none()
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(rgb(0x3a3d41))
            .child(if stopping {
                "停止中…"
            } else {
                "■ 停止"
            })
            .tooltip(|window, cx| {
                let text = "结束正在跑的 git。已经完成的部分不会撤销：\n\
                            push 可能已经到了远程，pull 可能已经取回";
                Tooltip::new(text).build(window, cx)
            })
            .map(|d| {
                if stopping {
                    return d.text_color(rgb(theme::META));
                }
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(0x45494e)))
                    .on_click(cx.listener(|this, _, _, cx| this.stop_sync(cx)))
            });
        Some(button.into_any_element())
    }

    /// 仓库开着时，每分钟问一次引擎要不要 Fetch。取回了什么由文件监听刷新出来。
    pub fn watch_remote(&mut self, path: String, cx: &mut Context<Self>) {
        // 测帧率时不要有别的动静
        if cfg!(feature = "scroll-bench") {
            return;
        }
        self._auto_fetch = Some(cx.spawn(async move |this, cx| {
            let mut wait = TICK;
            loop {
                cx.background_executor().timer(wait).await;
                wait = TICK;
                let ready = this.update(cx, |this, cx| {
                    let caps = this.sidebar.read(cx).capabilities();
                    caps.is_some_and(|c| c.remotes) && this.syncing().is_none()
                });
                match ready {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(_) => return,
                }
                let repo = path.clone();
                let work = cx.background_executor().spawn(async move {
                    remote::auto_fetch(&repo, prefs_file::auto_fetch_interval())
                });
                // 问不成多半是仓库刚被删掉，不为它每分钟打扰一次
                let Ok(status) = work.await else { continue };
                if status.outcome == Outcome::Busy {
                    wait = BUSY_RETRY;
                }
                let shown = this.update(cx, |this, cx| {
                    this.auto_fetch = Some(status);
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        }));
    }
}
