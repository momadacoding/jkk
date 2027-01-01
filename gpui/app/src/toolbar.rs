//! 仓库头：在哪条分支、Fetch / Pull / Push / Stash、正在做什么；最下面的状态栏；后台自动 Fetch。

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::auto_fetch::Outcome;
use jkk_core::engine::{remote, upstream};
use jkk_core::error::GitError;
use jkk_view::remote::auto_fetch::auto_fetch_note;
use jkk_view::remote::toolbar::{self, ToolbarAction};

use crate::icons::icon;
use crate::ops::Op;
use crate::text::short_hash;
use crate::{prefs_file, theme, JkkWindow, Load, Notice};

/// 菜单里的一项做什么。
type MenuRun = fn(&mut JkkWindow, &mut Window, &mut Context<JkkWindow>);

/// 多久问一次要不要自动 Fetch。到没到期由引擎判断。
pub const TICK: Duration = Duration::from_secs(60);
/// 引擎说别的仓库正在自动 Fetch 时，多久再问。
pub const BUSY_RETRY: Duration = Duration::from_secs(5);

/// 顶栏按钮共同的样子。颜色各自定。
fn button(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(32.))
        .px(px(11.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .rounded(px(7.))
}

fn picture(action: ToolbarAction) -> IconName {
    match action {
        ToolbarAction::Fetch => IconName::RefreshCw,
        ToolbarAction::Pull => IconName::ArrowDownToLine,
        ToolbarAction::Push => IconName::ArrowUpFromLine,
        ToolbarAction::Stash => IconName::Archive,
    }
}

/// 仓库头左边那块的宽。写死：检出别的分支时，右边的按钮不能跟着名字长短挪位。
const WHERE_WIDTH: f32 = 240.;

impl JkkWindow {
    /// 从左到右：在哪条分支、和远端差多少，四个同步按钮，正在做什么。
    pub fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let problem = match &self.refresh_error {
            Some(e) => Some(format!("刷新失败，显示的是之前的内容：{e}")),
            None => self.watch_problem.clone(),
        };
        div()
            .h(px(52.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(self.whereabouts(cx))
            .child(
                div()
                    .flex_none()
                    .w(px(1.))
                    .h(px(24.))
                    .mx(px(4.))
                    .bg(rgb(theme::BORDER)),
            )
            .children(self.sync_buttons(cx))
            .children(self.svn_buttons(cx))
            .children(self.svn_menu(cx))
            // 右边这几样靠右站：出现、消失都不挪动左边的按钮
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .justify_end()
                    .children(problem.map(|text| {
                        let text = SharedString::from(text);
                        let tip = text.clone();
                        div()
                            .id("problem")
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(theme::ERROR))
                            .child(text)
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })),
            )
            .children(self.doing().map(|text| {
                div()
                    .flex_none()
                    .max_w(relative(0.3))
                    .h(px(28.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .bg(rgba(theme::SELECTED_BG))
                    .child(div().min_w_0().truncate().child(text))
            }))
            .children(self.stop_button(cx))
            .child(self.command_buttons(cx))
    }

    fn whereabouts(&self, cx: &mut Context<Self>) -> Div {
        let sidebar = self.sidebar.read(cx);
        let caps = sidebar.capabilities();
        let (color, name, note) = match (&self.load, caps) {
            (Load::Loaded(model), Some(caps)) => {
                let head = model.head.as_deref().unwrap_or_default();
                let commit = model.head_commit.as_deref().unwrap_or_default();
                let name = sidebar
                    .head()
                    .unwrap_or_else(|| format!("游离 HEAD {}", short_hash(commit)));
                // 还没有提交的分支没有 ref，不能说成「不在分支上」
                let note = if head.is_empty() {
                    "还没有提交".to_string()
                } else {
                    toolbar::sync_note(sidebar.current(), &caps)
                };
                (sidebar.color_at(head), name, note)
            }
            (Load::Failed(_), _) => (None, "打不开".to_string(), String::new()),
            (Load::Setup(_), _) => (None, "还没有初始化".to_string(), "SVN 工作副本".to_string()),
            _ => (None, "正在读取…".to_string(), String::new()),
        };
        div()
            .flex_none()
            .w(px(WHERE_WIDTH))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex_none()
                    .size(px(12.))
                    .rounded_full()
                    .border_3()
                    .border_color(rgb(color.unwrap_or(theme::DISABLED))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .line_height(px(15.))
                            .text_color(rgb(theme::META))
                            .child(note),
                    ),
            )
    }

    /// 窗口最下面一行：仓库在哪、上次自动 Fetch。
    pub fn status_bar(&self, cx: &mut Context<Self>) -> Div {
        let path = self.repo.display().to_string();
        let note = self.auto_fetch.as_ref();
        let note = note.and_then(|s| auto_fetch_note(s, &self.tz));
        div()
            .flex_none()
            .h(px(26.))
            .flex()
            .items_center()
            .gap(px(16.))
            .px(px(14.))
            .bg(rgb(theme::RAIL))
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .text_size(px(11.))
            .text_color(rgb(theme::META))
            .child(div().min_w_0().truncate().child(path))
            .children(note.map(|note| div().min_w_0().truncate().child(note)))
            .child(self.activity_button(cx))
    }

    fn sync_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let sidebar = self.sidebar.read(cx);
        let (Load::Loaded(_), Some(caps)) = (&self.load, sidebar.capabilities()) else {
            return Vec::new();
        };
        let (ahead, behind) = sidebar.ahead_behind();
        let syncing = self.checking || self.syncing().is_some();
        let local = self.local.read(cx);
        let writing = local.busy();
        let halfway = local
            .operation()
            .is_some_and(|(state, _)| state != "normal");
        let next = toolbar::next(ahead, behind, halfway);
        toolbar::visible(&caps)
            .into_iter()
            .map(|action| {
                // Fetch 和 Push 不碰工作区，正在暂存、提交时也能点
                let off = syncing
                    || (writing && matches!(action, ToolbarAction::Pull | ToolbarAction::Stash));
                let go = next == Some(action) && !off;
                button(action.label())
                    // 数字出现、消失时后面的按钮不能挪位：双击 Pull 的第二下会落到 Push 上
                    .when(
                        matches!(action, ToolbarAction::Pull | ToolbarAction::Push),
                        |d| d.min_w(px(100.)),
                    )
                    .child(icon(picture(action), 15.))
                    .child(action.label())
                    .children(action.badge(ahead, behind).map(|n| {
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(!off && !go, |d| d.text_color(rgb(theme::ACCENT)))
                            .child(n)
                    }))
                    .tooltip(move |window, cx| Tooltip::new(action.tooltip()).build(window, cx))
                    .map(|d| {
                        if off {
                            // 底色淡一档：还看得出是按钮，也看得出现在点不了
                            return d.bg(rgb(theme::RAISED_OFF)).text_color(rgb(theme::META));
                        }
                        let d = if go {
                            d.bg(rgb(theme::ACCENT))
                                .text_color(rgb(theme::ON_ACCENT))
                                .hover(|s| s.bg(rgb(theme::ACCENT_HOVER)))
                        } else {
                            d.text_color(rgb(theme::MID))
                                .hover(|s| s.bg(rgba(theme::HOVER_BG)).text_color(rgb(theme::FG)))
                        };
                        d.cursor_pointer().on_click(cx.listener(
                            move |this, event: &ClickEvent, window, cx| {
                                this.on_toolbar(action, event.modifiers().control, window, cx);
                            },
                        ))
                    })
                    .into_any_element()
            })
            .collect()
    }

    /// 现在能不能更新、按组提交。不是 SVN 混合仓库时为 None。
    pub fn svn_ready(&self, cx: &App) -> Option<bool> {
        let ready = self.svn_state.can_update()?;
        let busy = self.checking
            || self.syncing().is_some()
            || self.on_svn_now()
            || self.local.read(cx).busy();
        Some(ready && !busy)
    }

    /// 只有 SVN 混合仓库才有。
    fn svn_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(ready) = self.svn_ready(cx) else {
            return Vec::new();
        };
        let off = !ready;
        type Click = fn(&mut JkkWindow, &mut Window, &mut Context<JkkWindow>);
        let update: Click = |this, window, cx| this.update_from_svn(window, cx);
        let group: Click = |this, window, cx| this.open_group_commit(None, window, cx);
        [
            (
                "svn-update",
                IconName::ArrowDownToLine,
                "SVN 更新",
                "从 SVN 服务器更新，再把你的提交接上去",
                update,
            ),
            (
                "svn-group",
                IconName::ArrowUpFromLine,
                "按组提交…",
                "只把一组本地提交（说明以 [组名] 开头）改到的内容提交到 SVN",
                group,
            ),
        ]
        .into_iter()
        .map(|(id, picture, label, tip, run)| {
            let d = button(id)
                .child(icon(picture, 15.))
                .child(label)
                .test_support()
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx));
            let d = if off {
                d.bg(rgb(theme::RAISED_OFF)).text_color(rgb(theme::META))
            } else {
                d.text_color(rgb(theme::MID))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(theme::HOVER_BG)).text_color(rgb(theme::FG)))
                    .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
            };
            d.into_any_element()
        })
        .collect()
    }

    /// 不常用的 SVN 操作。做不了时点了会说为什么。
    fn svn_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.svn_ready(cx)?;
        let this = cx.weak_entity();
        let menu = Button::new("svn-menu")
            .label("SVN")
            .dropdown_caret(true)
            .ghost()
            // 和旁边的按钮一样大小、一样深浅
            .small()
            .h(px(32.))
            .text_size(px(13.))
            .text_color(rgb(theme::MID))
            .dropdown_menu(move |menu, _, _| {
                let this = this.clone();
                let item = |label: &'static str, run: MenuRun| {
                    let this = this.clone();
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| run(this, window, cx));
                    })
                };
                menu.item(item("体检基线…", JkkWindow::start_check))
                    .item(item("纳入更多扩展名…", JkkWindow::ask_extensions))
                    .item(item("TortoiseSVN 钩子…", JkkWindow::ask_hooks))
            });
        Some(menu)
    }

    pub fn on_toolbar(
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
                    Ok(_) if !this.may_ask("强制推送", window, cx) => {}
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

    /// 只在连远程的三个跑着时出现。靠右站：出现、消失都不挪动左边的按钮。
    fn stop_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let stopping = self.syncing()?;
        let button = button("stop-sync")
            .bg(rgb(theme::RAISED))
            .child(if stopping { "停止中…" } else { "停止" })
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
                    .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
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
