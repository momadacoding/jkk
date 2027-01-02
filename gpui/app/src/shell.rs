//! 窗口的外框：仓库标签页、命令窗口、设置。每个标签页是一个 `JkkWindow`，切走之后照样在后台更新。

use std::collections::HashMap;
use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use jkk_core::engine::path::normalize;
use jkk_core::engine::session::RecentRepo;
use jkk_core::engine::worktree_ops::prune_trash_background;
use jkk_view::changes::commit::Draft;
use jkk_view::remote::auto_fetch::tab_tooltip;
use jkk_view::shell::palette::{app_entries, basename, repo_entries, touch, Act};
use jkk_view::shell::tabs::Tabs;

use crate::ask::OpenMenu;
use crate::checkout::Target;
use crate::commands::Commands;
use crate::copied::{self, Copied};
use crate::diff_pane::PrefsStore;
use crate::icons::icon;
use crate::ops::Op;
use crate::pages::Page;
use crate::palette::{Palette, PaletteEvent};
use crate::sidebar::Ask;
use crate::single_instance::Handover;
use crate::unseen::Unseen;
use crate::{desktop, session_file, settings, startup, theme, JkkWindow, RepoEvent};

pub struct Shell {
    /// 还没切过去看过的没有 `JkkWindow`：上次开着十个仓库，不该一启动就全读一遍
    tabs: Tabs<Option<Entity<JkkWindow>>>,
    recent: Vec<RecentRepo>,
    commands: Entity<Commands>,
    /// diff 的开关，所有标签页共用一份：各存各的会互相盖掉
    prefs: Entity<PrefsStore>,
    /// 关掉的标签页里没提交的说明，再打开时还给它。只在这次打开期间记着
    drafts: HashMap<String, Draft>,
    /// 标签页多了左右滚
    strip: ScrollHandle,
    palette: Option<Entity<Palette>>,
    /// 命令窗口里最近用过的
    used: Vec<String>,
    /// 用户动过标签页没有。没动过就不写回去：移动硬盘没插时有的仓库打不开，
    /// 马上存的话，盘插回来那几个标签也没了
    touched: bool,
    /// 上次开着哪些还在读
    restoring: bool,
    /// 关不掉标签页时说原因
    note: Option<String>,
    menu: OpenMenu,
    /// 还没看过的标签页，按路径
    unseen: HashMap<String, Unseen>,
    tz: TimeZone,
    _unseen: Option<Task<()>>,
    _keys: Subscription,
    _focus: Subscription,
}

impl Shell {
    pub fn new(repo: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let commands = cx.new(|cx| {
            let mut commands = Commands::default();
            commands.reload(cx);
            commands
        });
        let this = cx.weak_entity();
        let handle = window.window_handle();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != handle {
                return;
            }
            let used = this.update(cx, |this, cx| this.key(&event.keystroke, window, cx));
            if used.unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        let mut this = Shell {
            tabs: Tabs::default(),
            recent: Vec::new(),
            commands,
            prefs: cx.new(|_| PrefsStore::load()),
            drafts: HashMap::new(),
            strip: ScrollHandle::new(),
            palette: None,
            used: Vec::new(),
            touched: false,
            restoring: true,
            note: None,
            menu: OpenMenu::default(),
            unseen: HashMap::new(),
            tz: TimeZone::try_system().unwrap_or(TimeZone::UTC),
            // 测帧率时不要有别的动静
            _unseen: (!cfg!(feature = "scroll-bench")).then(|| Self::watch_unseen(cx)),
            _keys: keys,
            _focus: cx.observe_window_activation(window, |_, window, cx| {
                if !window.is_window_active() {
                    desktop::on_blur(cx);
                }
            }),
        };
        cx.observe_global::<Copied>(|_, cx| cx.notify()).detach();
        let asked = repo.map(|p| p.to_string_lossy().into_owned());
        if cfg!(feature = "scroll-bench") {
            // 测帧率时只开要测的那个
            this.restoring = false;
            if let Some(path) = asked {
                this.open(path, window, cx);
            }
            return this;
        }
        this.restore(asked, window, cx);
        this
    }

    /// `asked`：启动时点名要开的，还原完再打开，排在最后并显示它。
    fn restore(&mut self, asked: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let work = cx.background_executor().spawn(async {
            let view = session_file::load();
            // 删 worktree 之后的清理在后台跑，上次退出时可能没跑完
            if !cfg!(test) {
                prune_trash_background(view.recent.iter().map(|r| r.path.clone()).collect());
            }
            view
        });
        cx.spawn_in(window, async move |this, cx| {
            let view = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.restoring = false;
                this.recent = view.recent;
                // 等的时候用户可能已经自己开了一个
                if !this.touched {
                    for path in view.tabs {
                        this.tabs.open(path, || None);
                    }
                    let last = view.active_tab.and_then(|p| this.tabs.find(&p));
                    this.tabs.activate(last.unwrap_or(0));
                    match asked {
                        Some(path) => this.open(path, window, cx),
                        None => this.show_active(window, cx),
                    }
                } else {
                    // 停在他开的那个上，上次的补在后面，现在一起存
                    let mine = this.tabs.active().map(|t| t.path.clone());
                    for path in view.tabs.into_iter().chain(asked) {
                        this.tabs.open(path, || None);
                    }
                    if let Some(ix) = mine.and_then(|p| this.tabs.find(&p)) {
                        this.tabs.activate(ix);
                    }
                    this.changed(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn unseen_paths(&self) -> Vec<String> {
        let tabs = self.tabs.list().iter().filter(|t| t.view.is_none());
        tabs.map(|t| t.path.clone()).collect()
    }

    pub fn unknown(&self, paths: &[String]) -> Vec<String> {
        let new = paths.iter().filter(|p| !self.unseen.contains_key(*p));
        new.cloned().collect()
    }

    /// 问的时候可能已经切过去看了，或者关掉了：那就不要了。
    pub fn took_unseen(&mut self, path: String, found: Unseen, cx: &mut Context<Self>) {
        let wanted = self.unseen_paths();
        self.unseen.retain(|p, _| wanted.contains(p));
        if wanted.contains(&path) {
            self.unseen.insert(path, found);
            cx.notify();
        }
    }

    fn view(&self) -> Option<&Entity<JkkWindow>> {
        self.tabs.active()?.view.as_ref()
    }

    /// 换到了别的标签页：第一次看到它时才去读。
    fn show_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let active = self.tabs.active_index();
        self.strip.scroll_to_item(active);
        for (ix, tab) in self.tabs.list().iter().enumerate() {
            if let Some(view) = &tab.view {
                view.update(cx, |view, cx| view.set_shown(ix == active, cx));
            }
        }
        let (commands, prefs) = (self.commands.clone(), self.prefs.clone());
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        if tab.view.is_some() {
            return;
        }
        let path = PathBuf::from(&tab.path);
        let view = cx.new(|cx| JkkWindow::new(path, commands, prefs, window, cx));
        if let Some(draft) = self.drafts.remove(&normalize(&tab.path)) {
            let local = view.read(cx).local.clone();
            local.update(cx, |local, cx| local.restore_draft(draft, window, cx));
        }
        cx.subscribe_in(&view, window, |this, view, event, window, cx| match event {
            RepoEvent::FailedUnseen(why) => {
                let list = this.tabs.list().iter();
                let mut list = list.filter(|t| t.view.as_ref() == Some(view));
                let name = list.next().map_or("", |t| basename(&t.path));
                this.note = Some(format!("{name} {why}"));
                cx.notify();
            }
            RepoEvent::Open(path) => this.open(path.clone(), window, cx),
            RepoEvent::Deleted(path) => {
                if let Some(ix) = this.tabs.find(path) {
                    this.tabs.close(ix);
                    this.changed(window, cx);
                }
            }
        })
        .detach();
        // 标签上写着落后几个
        cx.observe(&view, |this, _, cx| {
            this.report_blocked(cx);
            cx.notify();
        })
        .detach();
        tab.view = Some(view);
    }

    /// 标签页变了：显示该显示的，记下来。
    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.touched = true;
        self.note = None;
        self.show_active(window, cx);
        // 关掉的标签页不再提醒
        self.report_blocked(cx);
        // 上次的还没读回来，现在存会把它们盖掉。读回来时再存
        if self.restoring {
            return;
        }
        let ticket = session_file::ticket();
        let tabs: Vec<_> = self.tabs.list().iter().map(|t| t.path.clone()).collect();
        let active = self.tabs.active().map(|t| t.path.clone());
        let work = cx
            .background_executor()
            .spawn(async move { session_file::save(ticket, tabs, active) });
        cx.spawn(async move |this, cx| {
            let Some(recent) = work.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.recent = recent;
                cx.notify();
            });
        })
        .detach();
    }

    /// 哪些仓库的自动跟进被挡下了：窗口不在眼前时靠任务栏和托盘提醒。
    fn report_blocked(&self, cx: &mut App) {
        let tabs = self.tabs.list().iter();
        let now = tabs.filter_map(|tab| {
            let view = tab.view.as_ref()?.read(cx);
            let skip = view.svn_state.facts.skip.as_ref()?;
            Some((tab.path.clone(), skip.message.clone()))
        });
        let now = now.collect();
        desktop::blocked(now, cx);
    }

    /// 又启动了一次：窗口已经拿出来了，带着仓库的就打开它。
    pub fn started(&mut self, by: Handover, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = by.repo {
            self.open_picked(path, window, cx);
        }
        if by.perf && !jkk_core::engine::perf::enabled() {
            let why = "jkk 已经在运行，--perf 没有生效。先完全退出，包括托盘图标，再带 --perf 启动";
            self.note = Some(why.to_string());
            cx.notify();
        }
    }

    fn open(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.open(path, || None);
        self.changed(window, cx);
        if let Some(view) = self.view().cloned() {
            view.update(cx, |view, cx| view.retry(window, cx));
        }
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.activate(ix);
        self.changed(window, cx);
    }

    /// 正在跑操作的仓库先不关：结果没人接，成没成都不知道。
    fn busy(&mut self, ix: usize, cx: &mut Context<Self>) -> bool {
        let tab = self.tabs.list().get(ix);
        let doing = tab.and_then(|t| {
            let view = t.view.as_ref()?.read(cx);
            let writing = || view.local.read(cx).busy().then(|| "正在写入…".to_string());
            view.doing()
                .or_else(writing)
                .or_else(|| view.setting_up(cx))
        });
        let Some(doing) = doing else { return false };
        let name = tab.map_or("", |t| basename(&t.path));
        self.note = Some(format!("{name} {doing} 等它做完再关"));
        cx.notify();
        true
    }

    /// 现在能不能退出。正在建库、换行符迁移时不能：停在半路，留下的仓库要么打不开，要么会慢慢冒出假的改动。
    pub fn may_quit(&mut self, cx: &mut Context<Self>) -> bool {
        let tabs = self.tabs.list().iter();
        let busy = tabs.filter_map(|t| {
            let what = t.view.as_ref()?.read(cx).must_finish(cx)?;
            Some(format!("{} {what}", basename(&t.path)))
        });
        let busy: Vec<_> = busy.collect();
        if busy.is_empty() {
            return true;
        }
        self.note = Some(format!("{} 等它做完再退出", busy.join("、")));
        cx.notify();
        false
    }

    /// 中键误点一下就关了，写了一半的说明不能跟着没。
    fn keep_draft(&mut self, ix: usize, cx: &App) {
        let Some(tab) = self.tabs.list().get(ix) else {
            return;
        };
        let Some(view) = &tab.view else { return };
        let draft = view.read(cx).local.read(cx).draft(cx);
        if draft != Draft::default() {
            self.drafts.insert(normalize(&tab.path), draft);
        }
    }

    fn close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.busy(ix, cx) {
            self.keep_draft(ix, cx);
            self.tabs.close(ix);
            self.changed(window, cx);
        }
    }

    /// `keep`：留下哪个；None 是全关。
    fn close_many(&mut self, keep: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.list().len();
        if (0..n).any(|ix| Some(ix) != keep && self.busy(ix, cx)) {
            return;
        }
        for ix in (0..n).filter(|ix| Some(*ix) != keep) {
            self.keep_draft(ix, cx);
        }
        match keep {
            Some(ix) => self.tabs.close_others(ix),
            None => self.tabs.close_all(),
        }
        self.changed(window, cx);
    }

    fn pick_repo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("打开仓库".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            // 取消、或平台对话框出错：什么都不做
            let Ok(Ok(Some(mut paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.pop() else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                this.open_picked(path.to_string_lossy().into_owned(), window, cx);
            });
        })
        .detach();
    }

    /// 选文件夹时，原来的标签页可能刚弹出确认框。这时换标签页，框就盖在新仓库上了。
    fn open_picked(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            let name = basename(&path);
            self.note = Some(format!("没有打开 {name}：先处理弹出来的框，再点一次「+」"));
            cx.notify();
            return;
        }
        self.open(path, window, cx);
    }

    /// 窗口里不管焦点在哪都管用的键。返回有没有用上。
    fn key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let m = &key.modifiers;
        let plain = !m.modified();
        let ctrl = m.secondary(cx) && m.number_of_modifiers() == 1;
        // 别的框开着时不插手。确认框可能弹在命令窗口上面，键要归它
        if window.has_active_dialog(cx) {
            return false;
        }
        if let Some(palette) = self.palette.clone() {
            if ctrl && key.key == "p" {
                self.close_palette(window, cx);
                return true;
            }
            let plain = plain || (key.key == "tab" && m.shift);
            return plain && palette.update(cx, |p, cx| p.key(&key.key, window, cx));
        }
        match key.key.as_str() {
            "p" if ctrl => self.open_palette(window, cx),
            "," if ctrl => settings::open(self.commands.clone(), window, cx),
            "tab" if m.control && (m.number_of_modifiers() == 1 || m.shift) => {
                if self.tabs.list().len() > 1 {
                    self.tabs.step(m.shift);
                    self.changed(window, cx);
                }
            }
            name => {
                let Some(view) = self.view().cloned() else {
                    return false;
                };
                return view.update(cx, |view, cx| match name {
                    "f" if ctrl => {
                        view.focus_search(window, cx);
                        true
                    }
                    "1" if ctrl => {
                        view.go_to(Page::Commits, cx);
                        true
                    }
                    "2" if ctrl => {
                        view.go_to(Page::Changes, cx);
                        true
                    }
                    "f3" if view.search.active() && (plain || m.shift) => {
                        view.search_step(m.shift, cx);
                        true
                    }
                    "up" | "down" if plain => view.arrow(name == "up", window, cx),
                    "escape" if plain => view.leave_search(window, cx),
                    _ => false,
                });
            }
        }
        true
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut entries = {
            let tabs: Vec<_> = self.tabs.list().iter().map(|t| t.path.as_str()).collect();
            repo_entries(&tabs, Some(self.tabs.active_index()), &self.recent)
        };
        if let Some(view) = self.view() {
            entries.extend(view.read(cx).palette_entries(cx));
        }
        entries.extend(app_entries());
        let used = self.used.clone();
        let repo = self.view().and_then(|v| v.read(cx).repo_path());
        let palette = cx.new(|cx| Palette::new(entries, used, repo, window, cx));
        cx.subscribe_in(&palette, window, |this, _, event, window, cx| {
            this.close_palette(window, cx);
            if let PaletteEvent::Run { id, act } = event {
                touch(&mut this.used, id);
                this.run(act.clone(), window, cx);
            }
        })
        .detach();
        self.palette = Some(palette);
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = self.palette.take() {
            // 焦点还回去：不然关掉之后，列表里的方向键、空格都没人接
            if let Some(before) = palette.read(cx).before.clone() {
                window.focus(&before, cx);
            }
            cx.notify();
        }
    }

    fn run(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            Act::Open(path) => return self.open(path, window, cx),
            Act::PickRepo => return self.pick_repo(window, cx),
            Act::Settings => return settings::open(self.commands.clone(), window, cx),
            _ => {}
        }
        let Some(view) = self.view().cloned() else {
            return;
        };
        view.update(cx, |view, cx| match act {
            Act::Checkout(name) => view.start(Op::Checkout(Target::Branch(name)), cx),
            Act::CheckoutRemote(name) => view.start(Op::Checkout(Target::Remote(name)), cx),
            Act::Toolbar { action, ctrl } => view.on_toolbar(action, ctrl, window, cx),
            Act::Custom(ix) => view.run_command(ix, cx),
            Act::Commits => view.go_to(Page::Commits, cx),
            Act::Changes => view.go_to(Page::Changes, cx),
            Act::Search => view.focus_search(window, cx),
            Act::SvnUpdate => view.update_from_svn(window, cx),
            Act::SvnGroupCommit => view.open_group_commit(None, window, cx),
            Act::SvnCheck => view.start_check(window, cx),
            Act::SvnExtend => view.ask_extensions(window, cx),
            Act::SvnHooks => view.ask_hooks(window, cx),
            Act::NewBranch => view.ask(&Ask::NewBranch(None), window, cx),
            Act::File(tab, path) => view.open_file(tab, &path, cx),
            // 前三个上面处理过，选文件在命令窗口里自己接着做
            Act::Open(_) | Act::PickRepo | Act::Settings | Act::PickFile(_) => {}
        });
    }

    fn tab(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.tabs.list().get(ix)?;
        let on = ix == self.tabs.active_index();
        let view = tab.view.as_ref().map(|v| v.read(cx));
        // 看过的问它自己，没看过的看后台问来的
        let unseen = self.unseen.get(&tab.path).filter(|_| view.is_none());
        let branch = match view {
            Some(v) => {
                let sidebar = v.sidebar.read(cx);
                sidebar.head().map(|name| (name, sidebar.ahead_behind().1))
            }
            None => unseen
                .and_then(|u| u.upstream.as_ref())
                .map(|u| (u.branch.clone(), u.behind)),
        };
        let fetched = match view {
            Some(v) => v.auto_fetch.as_ref(),
            None => unseen.and_then(|u| u.fetched.as_ref()),
        };
        let branch = branch.as_ref().map(|(name, n)| (name.as_str(), *n));
        let behind = branch.map_or(0, |(_, n)| n);
        let halfway = view.is_some_and(|v| v.halfway(cx));
        let tip = SharedString::from(tab_tooltip(&tab.path, branch, fetched, &self.tz));
        let this = cx.weak_entity();
        let el = div()
            .id(SharedString::from(format!("tab {}", tab.path)))
            .group("tab")
            .flex_shrink(1.)
            .min_w(px(130.))
            .max_w(px(220.))
            .h(px(30.))
            .pl(px(12.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded(px(7.))
            .cursor_pointer()
            .map(|d| {
                if on {
                    d.bg(rgb(theme::RAISED)).text_color(rgb(theme::FG))
                } else {
                    d.text_color(rgb(theme::META))
                        .hover(|s| s.bg(rgba(theme::HOVER_BG)).text_color(rgb(theme::FG)))
                }
            })
            // 有合并停在半路
            .when(halfway, |d| {
                let dot = div().flex_none().size(px(7.)).rounded_full();
                d.child(dot.bg(rgb(theme::WARN)))
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(basename(&tab.path).to_string()),
            )
            .when(behind > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::ACCENT))
                        .child(format!("↓{behind}")),
                )
            })
            .child(
                div()
                    .id("close")
                    .ml_auto()
                    .flex_none()
                    .p(px(3.))
                    .rounded(px(4.))
                    // 位置一直占着，出现时名字不会跳
                    .when(!on, |d| {
                        d.opacity(0.).group_hover("tab", |s| s.opacity(1.))
                    })
                    .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
                    .child(icon(IconName::X, 12.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close(ix, window, cx);
                    })),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.activate(ix, window, cx)))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| this.close(ix, window, cx)),
            )
            .when(!self.menu.is_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .context_menu(move |menu, _, cx| {
                let opened = cx.entity();
                let _ = this.update(cx, |this, cx| {
                    let closed = cx.subscribe(&opened, |this, _, _: &DismissEvent, cx| {
                        this.menu.closed();
                        cx.notify();
                    });
                    this.menu.opened(&opened, closed);
                });
                let item = |label: &'static str, what: fn(&mut Shell, usize, &mut Window, &mut Context<Shell>)| {
                    let this = this.clone();
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| what(this, ix, window, cx));
                    })
                };
                menu.item(item("关闭", |this, ix, window, cx| this.close(ix, window, cx)))
                    .item(item("关闭其他", |this, ix, window, cx| {
                        this.close_many(Some(ix), window, cx);
                    }))
                    .item(item("全部关闭", |this, _, window, cx| {
                        this.close_many(None, window, cx);
                    }))
            });
        Some(el.into_any_element())
    }

    fn top(&self, cx: &mut Context<Self>) -> Div {
        let square = |id: &'static str, name: IconName, tip: &'static str| {
            div()
                .id(id)
                .flex_none()
                .p(px(7.))
                .rounded(px(7.))
                .cursor_pointer()
                .text_color(rgb(theme::MID))
                .hover(|s| s.bg(rgba(theme::HOVER_BG)).text_color(rgb(theme::FG)))
                .child(icon(name, 15.))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        };
        let tabs: Vec<_> = (0..self.tabs.list().len())
            .filter_map(|ix| self.tab(ix, cx))
            .collect();
        div()
            .flex_none()
            .h(px(42.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .bg(rgb(theme::RAIL))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .id("tab-strip")
                            .min_w_0()
                            .flex()
                            .gap(px(4.))
                            .overflow_x_scroll()
                            .track_scroll(&self.strip)
                            .children(tabs),
                    )
                    .child(
                        square("open-repo", IconName::Plus, "打开仓库…").on_click(
                            cx.listener(|this, _, window, cx| this.pick_repo(window, cx)),
                        ),
                    ),
            )
            .child(
                div()
                    .id("palette-entry")
                    .flex_none()
                    .w(px(280.))
                    .h(px(28.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(rgb(theme::BORDER))
                    .bg(rgb(theme::BG))
                    .cursor_pointer()
                    .text_color(rgb(theme::META))
                    .hover(|s| s.border_color(rgb(theme::DISABLED)))
                    .child(icon(IconName::Search, 13.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child("搜仓库、分支、命令"),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(5.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(theme::BORDER))
                            .text_size(px(10.))
                            .child("Ctrl P"),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx))),
            )
            .child(
                square("settings", IconName::Settings2, "设置（Ctrl+,）").on_click(cx.listener(
                    |this, _, window, cx| settings::open(this.commands.clone(), window, cx),
                )),
            )
    }

    /// 一个仓库都没开。
    fn welcome(&self, cx: &mut Context<Self>) -> AnyElement {
        let recent = self.recent.iter().take(8).enumerate().map(|(ix, r)| {
            let path = r.path.clone();
            let name = basename(&r.path).to_string();
            div()
                .id(("recent", ix))
                .px(px(12.))
                .py(px(7.))
                .rounded(px(7.))
                .map(|d| {
                    if !r.exists {
                        return d.text_color(rgb(theme::META));
                    }
                    d.cursor_pointer()
                        .hover(|s| s.bg(rgba(theme::HOVER_BG)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open(path.clone(), window, cx);
                        }))
                })
                .child(if r.exists {
                    name
                } else {
                    format!("{name}（目录不在了）")
                })
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(rgb(theme::META))
                        .child(r.path.clone()),
                )
        });
        let list = div()
            .w(px(420.))
            .flex()
            .flex_col()
            .children(recent.collect::<Vec<_>>());
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(18.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("打开一个仓库"),
            )
            .child(
                div()
                    .id("welcome-open")
                    .h(px(34.))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .bg(rgb(theme::ACCENT))
                    .text_color(rgb(theme::ON_ACCENT))
                    .hover(|s| s.bg(rgb(theme::ACCENT_HOVER)))
                    .child(icon(IconName::FolderOpen, 15.))
                    .child("选择文件夹…")
                    .on_click(cx.listener(|this, _, window, cx| this.pick_repo(window, cx))),
            )
            .when(!self.recent.is_empty(), |d| {
                d.child(div().text_color(rgb(theme::META)).child("最近打开过"))
                    .child(list)
            })
            .into_any_element()
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_window_title(&match self.tabs.active() {
            Some(tab) => format!(
                "{}（GPUI 预览） — {}",
                startup::title(),
                basename(&tab.path)
            ),
            None => format!("{}（GPUI 预览）", startup::title()),
        });
        let body = match self.view() {
            Some(view) => div()
                .flex_1()
                .min_h_0()
                .child(view.clone())
                .into_any_element(),
            None if self.restoring => div().flex_1().into_any_element(),
            None => self.welcome(cx),
        };
        let note = self.note.clone().map(|text| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(14.))
                .py(px(5.))
                .bg(rgb(theme::WARN_BG))
                .child(div().flex_1().min_w_0().truncate().child(text))
                .child(
                    div()
                        .id("shell-note-close")
                        .cursor_pointer()
                        .child("知道了")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.note = None;
                            cx.notify();
                        })),
                )
        });
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::BG))
            .text_color(rgb(theme::FG))
            .text_size(px(12.))
            .font_family(theme::UI_FONT)
            .child(self.top(cx))
            .children(note)
            .child(body)
            .children(self.palette.clone())
            .children(copied::toast(cx))
    }
}

#[cfg(test)]
#[path = "shell_tests.rs"]
mod tests;
