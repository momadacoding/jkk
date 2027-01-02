//! jkk 的 GPUI 前端（迁移中：提交图、提交详情、暂存与取消暂存，仓库有变化时自动刷新）。
//!
//! 用法：`jkk-gpui [仓库路径]`。不给路径时弹出目录选择框；标签页右边的「+」再开一个。
//! 读图走 jkk-core 的 `graph::load`（libgit2，只读），布局走 jkk-view（与 Tauri 版同一套算法）。

// 不弹控制台窗口：与 Tauri 版一致（src-tauri/src/main.rs）
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activity;
mod ask;
mod baseline_check;
#[cfg(feature = "scroll-bench")]
mod bench;
mod blame;
mod block_button;
mod browse;
mod changes;
mod checkout;
mod commands;
mod commit_actions;
mod copied;
mod delete_branch;
mod delete_worktree;
mod desktop;
mod detail;
mod dev_profile;
mod diff_pane;
mod driver_bar;
mod extend_dialog;
mod external;
mod fatal;
mod file_history;
mod file_menu;
mod group_dialog;
mod holders;
mod hooks_dialog;
mod icons;
mod local_changes;
mod logging;
mod measure;
mod navigate;
mod operation_bar;
mod ops;
mod pages;
mod paint;
mod palette;
mod panes;
mod prefs_file;
mod prepare;
mod search_bar;
mod server_audit;
mod session_file;
mod settings;
mod setup;
mod sheet_dialog;
mod shell;
mod sidebar;
mod single_instance;
mod split_dialog;
mod startup;
mod svn_flow;
mod svn_history;
mod svn_state;
mod svn_user;
#[cfg(test)]
mod test_repo;
mod text;
mod theme;
mod toolbar;
mod unseen;

use std::path::PathBuf;
use std::rc::Rc;

use ask::OpenMenu;
use changes::{Changes, Nudge};
use detail::{DetailEvent, DetailView, Subject};
use diff_pane::PrefsStore;
use file_history::FileHistory;
use file_menu::FileAsk;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::scroll::ScrollbarMode;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use jkk_core::engine::auto_fetch::AutoFetchStatus;
use jkk_view::commit::detail::workdir_label;
use jkk_view::graph::keep_scroll::kept_scroll;
use jkk_view::graph::lane_branch::format_lane_branch;
use jkk_view::graph::model::{GraphModel, LANE_WIDTH, ROW_HEIGHT};
use jkk_view::graph::paths::{lane_color, lane_tint};
use jkk_view::graph::ref_pills::{build_ref_pills, gone_upstream_tooltip};
use jkk_view::graph::standing::Standing;
use jkk_view::graph::workdir::{is_unborn_head, unborn_graph_hint, GraphState};
use jkk_view::refs::prs::PrIndex;
use jkk_view::shell::palette::{scope_entries, Scope};
use jkk_view::sidebar::rows::{Row, RowKind};
use jkk_view::sidebar::stash_label::stash_commit;
use jkk_view::svn::baseline::check_blocked;
use jkk_view::svn::extensions::extend_blocked;
use local_changes::{LocalChanges, WriteFailed};
use ops::{Offer, Running};
use pages::Page;
use panes::{Fixed, Pane, Shared};
use sidebar::{Sidebar, SidebarEvent};

/// 提交行随选中与否变化的颜色。
struct RowColors {
    /// 平时的底色；没选中时不画
    bg: Option<u32>,
    hover_bg: u32,
    meta: u32,
    hash: u32,
}

/// 选中用蓝底，不和悬停共用淡灰，否则鼠标移到别的行时看不出点的是哪一行。
/// GPUI 的悬停样式会盖过平时的底色，所以选中行的悬停色也得是蓝的。
fn row_colors(selected: bool) -> RowColors {
    if selected {
        RowColors {
            bg: Some(theme::SELECTED_BG),
            hover_bg: theme::SELECTED_BG,
            meta: theme::MID,
            hash: theme::MID,
        }
    } else {
        RowColors {
            bg: None,
            hover_bg: theme::HOVER_BG,
            meta: theme::META,
            hash: theme::META,
        }
    }
}

/// 图那一列最多画这么多条车道，再多的被裁掉（Tauri 版是横向滚动，1b 先不做）。
const MAX_VISIBLE_LANES: usize = 24;

/// 窗口窄于这个宽度，详情默认放在图的下面。
const SIDE_BY_SIDE_FROM: f32 = 1100.;

/// 说明右边还画哪几列。列表窄了先省提交号，再省作者：点开就看得到。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Columns {
    All,
    AuthorAndDate,
    Date,
    /// 只到哪一天
    Day,
}

impl Columns {
    fn fit(width: f32) -> Self {
        match width {
            w if w >= 860. => Columns::All,
            w if w >= 640. => Columns::AuthorAndDate,
            w if w >= 460. => Columns::Date,
            _ => Columns::Day,
        }
    }
}

enum Load {
    Loading,
    Loaded(Rc<GraphModel>),
    Failed(String),
    /// SVN 工作副本，还没有交给 git 管
    Setup(Entity<setup::Setup>),
}

/// 工具栏下面的一条提示，点「关闭」收起。
struct Notice {
    text: String,
    /// 操作失败的说明，留到用户关掉或下一次操作；否则点了别处就收起
    keep: bool,
    /// 说的是做成了，不用红字
    good: bool,
    /// 说的是仓库停在半路，收尾之后就过时了
    halfway: bool,
}

impl Notice {
    fn error(text: impl Into<String>) -> Self {
        Notice {
            text: text.into(),
            keep: true,
            good: false,
            halfway: false,
        }
    }

    fn passing(text: impl Into<String>) -> Self {
        Notice {
            text: text.into(),
            keep: false,
            good: false,
            halfway: false,
        }
    }

    fn done(text: impl Into<String>) -> Self {
        Notice {
            text: text.into(),
            keep: false,
            good: true,
            halfway: false,
        }
    }
}

/// 要外框来做的事。
pub enum RepoEvent {
    /// 在标签页里打开这个目录
    Open(String),
    /// 这个目录刚被删掉
    Deleted(String),
    /// 切走之后才失败的事，要在别的标签页上也看得到
    FailedUnseen(String),
}

impl EventEmitter<RepoEvent> for JkkWindow {}

/// 一个标签页：一个仓库的全部界面。
struct JkkWindow {
    /// 在后台做完事之后弹框用
    handle: AnyWindowHandle,
    repo: PathBuf,
    /// 这个标签页正显示着。没显示的不能弹框：框会盖在别的仓库上，点下去动的却是这个
    shown: bool,
    load: Load,
    scroll: UniformListScrollHandle,
    tz: TimeZone,
    page: Page,
    /// 正在看哪个文件的历史，只在 `Page::File` 时有
    history: Option<Entity<FileHistory>>,
    /// 从哪一页进的文件历史，返回时回到那里
    history_from: Page,
    history_split: Pane<Fixed>,
    /// diff 的开关，全窗口一份
    prefs: Entity<PrefsStore>,
    /// 选中的提交。去看工作区的改动时也留着，回到提交图还在
    selected: Option<String>,
    /// 焦点给了提交图。点一下图就给它，方向键才从输入框、diff 回到图上
    graph_focus: FocusHandle,
    merge: navigate::Merge,
    detail: Entity<DetailView>,
    local: Entity<LocalChanges>,
    sidebar: Entity<Sidebar>,
    /// 侧边栏的宽度
    side_split: Pane<Fixed>,
    notice: Option<Notice>,
    /// 上一次看时仓库停在半路
    was_halfway: bool,
    /// 正在做的操作。换仓库也留着，换回来还看得到、停得掉
    running: Vec<Running>,
    /// 还能撤销、还能再试的，各占一行，别的提示冲不掉
    offers: Vec<Offer>,
    op_seq: u64,
    activity: activity::Activity,
    commands: Entity<commands::Commands>,
    search: search_bar::Search,
    svn: svn_history::SvnHistory,
    svn_state: svn_state::SvnState,
    drivers: driver_bar::Drivers,
    /// 点了还没真正开始：在查合并风险，或在算强推会丢什么
    checking: bool,
    auto_fetch: Option<AutoFetchStatus>,
    /// 后台自动 Fetch 的计时
    _auto_fetch: Option<Task<()>>,
    /// 第几次打开仓库。迟到的结果靠它认出是不是上一个仓库的
    opened: u64,
    prs: Rc<PrIndex>,
    /// 第几次读 PR。先发的可能后到
    prs_seq: u64,
    /// 提交行上的右键菜单
    menu: OpenMenu,
    /// 检出后要跟过去、但图上还没有的提交
    follow: Option<String>,
    /// 催当前仓库重读
    nudge: Option<Nudge>,
    /// 上下分栏的高度；换仓库时也保留
    split: Pane<Fixed>,
    /// 左右分栏的宽度
    side_by_side: Pane<Shared>,
    /// 用户把详情放到了下面还是右边；没选过时跟着窗口宽度走
    detail_below: Option<bool>,
    /// 提交列表放得下几列
    columns: Columns,
    /// 最近一次刷新没成功的原因；图还是之前的
    refresh_error: Option<String>,
    /// 监听出了问题：可能要重新打开才看得到新变化
    watch_problem: Option<String>,
    #[cfg(feature = "scroll-bench")]
    bench: Option<bench::Bench>,
    /// 读取与监听当前仓库
    _task: Option<Task<()>>,
}

/// 图上的一行，或收进某个 SVN 节点的本地提交，连同它在图上的处境。
fn subject(model: &GraphModel, id: &str) -> Option<Subject> {
    let on_graph = model.commits.iter().find(|c| c.id == id);
    let folded = model.delivered(id);
    let commit = on_graph.or(folded.map(|(commit, _)| commit))?;
    Some(Subject {
        branch: model.lane_branches.get(id).map(format_lane_branch),
        svn: model.svn.get(id).cloned(),
        owner: folded.map(|(_, owner)| owner.to_string()),
        ..Subject::new(commit.clone())
    })
}

/// 当前分支还没有的 revision，写明该点哪个按钮。
fn standing_tag(ix: usize, standing: Standing) -> Option<impl IntoElement> {
    let (label, tip) = match standing {
        Standing::Here => return None,
        Standing::ToFollow => ("待跟进", "当前分支还没有它，跟进之后才有"),
        Standing::ToUpdate => (
            "未更新",
            "只在服务器上，还没更新下来。点工具栏的「SVN 更新」",
        ),
    };
    Some(
        div()
            .id(("standing", ix))
            .flex_none()
            .px(px(5.))
            .rounded(px(3.))
            .border_1()
            .border_color(rgb(theme::BORDER))
            .text_color(rgb(theme::MID))
            .text_size(px(10.))
            .line_height(px(16.))
            .child(label)
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
            }),
    )
}

impl JkkWindow {
    fn new(
        repo: PathBuf,
        commands: Entity<commands::Commands>,
        prefs: Entity<PrefsStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&commands, |_, _, cx| cx.notify()).detach();
        let search = search_bar::Search::new(window, cx);
        // 读不到系统时区时退回 UTC，不让窗口起不来
        let tz = TimeZone::try_system().unwrap_or(TimeZone::UTC);
        let detail = cx.new(|cx| DetailView::new(tz.clone(), prefs.clone(), cx));
        let local = cx.new(|cx| LocalChanges::new(prefs.clone(), window, cx));
        cx.subscribe(&local, |this: &mut Self, _, ask: &FileAsk, cx| {
            this.on_file(ask, cx)
        })
        .detach();
        cx.subscribe(&local, |this: &mut Self, _, failed: &WriteFailed, cx| {
            this.say_if_unseen(&failed.0, cx);
        })
        .detach();
        // 工作区那一行和工具栏写着改动数
        cx.observe(&local, |this, _, cx| {
            this.drop_halfway_notice(cx);
            this.drivers_after_write(cx);
            cx.notify();
        })
        .detach();
        cx.subscribe_in(&detail, window, |this, _, event, window, cx| match event {
            DetailEvent::Reveal(id) => this.reveal_or_say(id, "父提交", cx),
            DetailEvent::File(ask) => this.on_file(ask, cx),
            DetailEvent::Move => {
                let below = !this.below(window);
                this.detail_below = Some(below);
                prefs_file::update_layout(|l| l.set_detail_below(below));
                cx.notify();
            }
        })
        .detach();
        let sidebar = cx.new(|cx| Sidebar::new(window, cx));
        cx.subscribe_in(&sidebar, window, |this, _, event, window, cx| {
            this.on_sidebar(event, window, cx);
        })
        .detach();
        // 正在看的 stash 可能刚被删掉
        cx.observe(&sidebar, |this, _, cx| this.drop_stale_selection(cx))
            .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            this.on_window_active(window.is_window_active(), cx);
        })
        .detach();
        // 可能刚打开了自动跟进
        cx.observe_global::<settings::Saved>(|this, cx| this.check_svn(false, cx))
            .detach();
        let mut this = JkkWindow {
            handle: window.window_handle(),
            repo: repo.clone(),
            shown: true,
            load: Load::Loading,
            scroll: UniformListScrollHandle::new(),
            tz,
            page: Page::Commits,
            history: None,
            history_from: Page::Commits,
            history_split: Pane::<Fixed>::new(&panes::HISTORY, cx),
            prefs,
            selected: None,
            graph_focus: cx.focus_handle(),
            merge: navigate::Merge::default(),
            detail,
            local,
            sidebar,
            side_split: Pane::<Fixed>::new(&panes::SIDE, cx),
            notice: None,
            was_halfway: false,
            running: Vec::new(),
            offers: Vec::new(),
            op_seq: 0,
            activity: activity::Activity::default(),
            commands,
            search,
            svn: svn_history::SvnHistory::default(),
            svn_state: svn_state::SvnState::default(),
            drivers: driver_bar::Drivers::default(),
            checking: false,
            auto_fetch: None,
            _auto_fetch: None,
            opened: 0,
            prs: Rc::default(),
            prs_seq: 0,
            menu: OpenMenu::default(),
            follow: None,
            nudge: None,
            split: Pane::<Fixed>::new(&panes::DETAIL_BELOW, cx),
            side_by_side: Pane::<Shared>::new(&panes::DETAIL_BESIDE, cx),
            detail_below: prefs_file::layout().detail_below(),
            columns: Columns::All,
            refresh_error: None,
            watch_problem: None,
            #[cfg(feature = "scroll-bench")]
            bench: bench::Bench::from_env(),
            _task: None,
        };
        this.start_load(repo, window, cx);
        this
    }

    fn start_load(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.repo.clone_from(&path);
        self.scroll = UniformListScrollHandle::new();
        self.show_page(Page::Commits, cx);
        self.selected = None;
        self.refresh_error = None;
        self.watch_problem = None;
        self.notice = None;
        self.was_halfway = false;
        self.offers.clear();
        self.checking = false;
        self.auto_fetch = None;
        self._auto_fetch = None;
        self.svn = svn_history::SvnHistory::default();
        self.search.forget_repo();
        self.svn_state = svn_state::SvnState::default();
        self.drivers = driver_bar::Drivers::default();
        self.opened += 1;
        self.prs = Rc::default();
        self.menu.closed();
        self.follow = None;
        self.nudge = None;
        self.detail.update(cx, |detail, cx| detail.clear(cx));
        let Some(path) = path.to_str().map(str::to_string) else {
            self._task = None;
            self.local
                .update(cx, |local, cx| local.set_repo(None, window, cx));
            self.sidebar
                .update(cx, |sidebar, cx| sidebar.set_repo(None, window, cx));
            self.load = Load::Failed("仓库路径不是有效的 UTF-8".to_string());
            cx.notify();
            return;
        };
        self.load = Load::Loading;
        self.local.update(cx, |local, cx| {
            local.set_repo(Some(path.clone()), window, cx);
        });
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_repo(Some(path.clone()), window, cx);
        });
        self.load_prs(path.clone(), cx);
        self.watch_remote(path.clone(), cx);
        // 先开监听再读：读的过程中有变化多半会再读一遍。监听要一小会儿才挂好，
        // 恰好落在那之前、又在读完之后的变化要等下一次才看得到
        let changes = Changes::watch(&path);
        self.nudge = Some(changes.nudge());
        // 一个仓库一条任务，从头管到尾：换仓库时它连同监听一起丢弃，旧仓库的结果不会再送到
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let graph_path = path.clone();
                let Ok(page) = this.update(cx, |this, _| this.svn.page.clone()) else {
                    return;
                };
                // 读图与布局都在后台线程：5000 个提交的布局也要几十毫秒，不卡界面
                let read = cx
                    .background_executor()
                    .spawn(async move { svn_history::read(&graph_path, page) })
                    .await;
                let shown = this.update_in(cx, |this, window, cx| {
                    this.took_reading(read, window, cx);
                });
                if shown.is_err() {
                    return;
                }
                // 读的时候来的变化攒成一次，不会越积越多
                loop {
                    let batch = changes.next().await;
                    if let Some(problem) = batch.problem {
                        let shown = this.update(cx, |this, cx| {
                            this.watch_problem = Some(problem);
                            cx.notify();
                        });
                        if shown.is_err() {
                            return;
                        }
                    }
                    if batch.changed {
                        // 不等它：大工作副本上读状态要一秒多，图不该跟着慢
                        let asked = this.update(cx, |this, cx| {
                            this.local.update(cx, |local, cx| match batch.nudged {
                                true => local.refresh(cx),
                                false => local.files_changed(cx),
                            });
                            this.sidebar.update(cx, |sidebar, cx| sidebar.refresh(cx));
                            if let Some(history) = &this.history {
                                history.update(cx, |history, cx| history.changed(false, cx));
                            }
                        });
                        if asked.is_err() {
                            return;
                        }
                        break;
                    }
                }
            }
        }));
        cx.notify();
    }

    /// 没初始化的 SVN 工作副本：换成初始化页。
    fn show_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path() else { return };
        // 不再监听：建库途中 .git 一出现就去读图，会把还没看完的结果页换掉
        self._task = None;
        self.nudge = None;
        self._auto_fetch = None;
        self.watch_problem = None;
        self.local
            .update(cx, |local, cx| local.set_repo(None, window, cx));
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.set_repo(None, window, cx));
        let owner = cx.weak_entity();
        let setup = cx.new(|cx| setup::Setup::new(owner, path, window, cx));
        self.load = Load::Setup(setup);
        cx.notify();
    }

    /// 又打开了一次：上次没打开的再试，可能已经处理好了。
    pub fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.load, Load::Failed(_)) {
            self.start_load(self.repo.clone(), window, cx);
        }
    }

    /// 换上刚读回来的图，用户正在看的东西尽量不动。
    fn show_graph(&mut self, result: Result<GraphModel, String>, cx: &mut Context<Self>) {
        cx.notify();
        let model = match result {
            Ok(model) => model,
            Err(msg) => {
                // 已经有图就留着：git 正在写的那一瞬间读不到是常事，下一次变化会再读
                if matches!(self.load, Load::Loaded(_)) {
                    self.refresh_error = Some(msg);
                } else {
                    self.load = Load::Failed(msg);
                }
                return;
            }
        };
        self.refresh_error = None;
        if let Load::Loaded(old) = &self.load {
            if let Some(history) = self
                .history
                .as_ref()
                .filter(|_| old.head_commit != model.head_commit)
            {
                history.update(cx, |history, cx| history.changed(true, cx));
            }
            let list = &self.scroll.0.borrow().base_handle;
            let mut offset = list.offset();
            let top = kept_scroll(
                &old.commits,
                &model.commits,
                -f32::from(offset.y),
                ROW_HEIGHT,
            );
            offset.y = px(-top);
            list.set_offset(offset);
        }
        if let Some(id) = &self.selected {
            // 提交本身不会变，不重读；变的是它在哪条分支上、收没收进 SVN 节点。
            // 不在图上了（被改写、分支删了、挤出条数上限）就收起详情
            if let Some(subject) = subject(&model, id) {
                self.detail
                    .update(cx, |detail, cx| detail.renew(subject, cx));
            }
        }
        let first = !matches!(self.load, Load::Loaded(_));
        let model = Rc::new(model);
        self.load = Load::Loaded(model.clone());
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.set_graph(model.clone(), cx));
        // 选着的基线刚换成了 SVN 节点：选中跟过去，不当成「不在了」
        let moved = self.selected.as_ref().and_then(|id| {
            let row = model.row_of(id)?;
            Some(model.commits.get(row)?.id.clone())
        });
        if let Some(id) = moved {
            self.select(&id, cx);
        }
        self.refresh_search();
        self.read_paths(cx);
        self.drop_stale_selection(cx);
        // 刚打开：停在当前提交上，方向键从这里开始走
        let head = model
            .head
            .as_ref()
            .filter(|_| first && self.follow.is_none());
        if let Some(head) = head {
            self.select(head, cx);
            if let Some(ix) = model.commits.iter().position(|c| &c.id == head) {
                self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
            }
        }
        if let Some(head) = self.follow.take() {
            // 还没有：这一份是检出之前开始读的，等下一份
            if !self.reveal(&head, cx) {
                self.follow = Some(head);
            }
        }
    }

    /// 选中的提交不在图上、也不是 stash 了：收起详情。
    fn drop_stale_selection(&mut self, cx: &mut Context<Self>) {
        let (Some(id), Load::Loaded(model)) = (&self.selected, &self.load) else {
            return;
        };
        let there = model.commits.iter().any(|c| &c.id == id)
            || model.delivered(id).is_some()
            || self.sidebar.read(cx).may_have_stash(id);
        if !there {
            self.selected = None;
            self.detail.update(cx, |detail, cx| detail.deselect(cx));
            self.sidebar.update(cx, |sidebar, cx| sidebar.unlight(cx));
            cx.notify();
        }
    }

    /// 切到了这个标签页，或切走了。
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        let left = std::mem::replace(&mut self.shown, shown) && !shown;
        self.sync_local(cx);
        if shown {
            self.check_svn(false, cx);
        } else if left {
            self.mark_svn(cx);
        }
    }

    /// 初始化页正在查或正在建库。
    pub fn setting_up(&self, cx: &App) -> Option<String> {
        let Load::Setup(setup) = &self.load else {
            return None;
        };
        let busy = setup.read(cx).busy();
        busy.then(|| "正在初始化…".to_string())
    }

    /// 停在半路就没法收拾的事，做完之前不能退出。
    pub fn must_finish(&self, cx: &App) -> Option<String> {
        self.setting_up(cx).or_else(|| self.half_way())
    }

    /// 等了一会儿之后，还能不能弹框。切走了就不弹，在这一页留句话；开着别的框时也不盖上去。
    fn may_ask(&mut self, what: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.shown {
            self.notice = Some(Notice::error(format!(
                "没有{what}：确认之前切到了别的标签页，要的话再点一次"
            )));
            cx.notify();
            return false;
        }
        !window.has_active_dialog(cx)
    }

    /// 切走之后才失败：这一页的提示没人看得到，交给外框说。
    fn say_if_unseen(&self, text: &str, cx: &mut Context<Self>) {
        if !self.shown {
            cx.emit(RepoEvent::FailedUnseen(text.to_string()));
        }
    }

    /// 用户转去做别的了：收起不需要留着的提示。
    fn drop_passing_notice(&mut self, cx: &mut Context<Self>) {
        if self.notice.as_ref().is_some_and(|n| !n.keep) {
            self.notice = None;
            cx.notify();
        }
    }

    /// 自己刚改过仓库：图、改动、侧边栏都重读，不等监听。
    fn reread(&mut self, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |sidebar, cx| sidebar.refresh(cx));
        if let Some(nudge) = &self.nudge {
            nudge.changed();
        }
    }

    fn on_sidebar(&mut self, event: &SidebarEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            SidebarEvent::Select(row) => {
                window.focus(&self.graph_focus, cx);
                self.show_row(row, cx);
            }
            SidebarEvent::Do(op) => self.start(op.clone(), cx),
            SidebarEvent::Merge(op) => self.start_merge(op.clone(), window, cx),
            SidebarEvent::Ask(ask) => self.ask(ask, window, cx),
            SidebarEvent::OpenWorktree(path) => {
                let dir = PathBuf::from(path);
                // 目录可能已经被手工删掉，登记还在。换过去只会得到一个打不开的窗口
                if dir.is_dir() {
                    cx.emit(RepoEvent::Open(path.clone()));
                } else {
                    self.notice = Some(Notice::error(format!("目录不存在，打不开：{path}")));
                    cx.notify();
                }
            }
        }
    }

    /// 侧边栏里点了一行：在图上定位，或看 stash 的内容。
    fn show_row(&mut self, row: &Row, cx: &mut Context<Self>) {
        self.drop_passing_notice(cx);
        self.follow = None;
        if !matches!(
            row.kind,
            RowKind::Head { .. } | RowKind::Group | RowKind::Empty | RowKind::Error
        ) {
            self.show_page(Page::Commits, cx);
        }
        let hash = match &row.kind {
            RowKind::Branch { hash, .. } | RowKind::Remote { hash } | RowKind::Tag { hash } => hash,
            // 还没有提交的 worktree：图上本来就没有它，不是错误
            RowKind::Worktree { head, .. } if is_unborn_head(head) => return,
            RowKind::Worktree { head, .. } => head,
            RowKind::Stash { hash, .. } => return self.show_stash(hash, cx),
            RowKind::Head { .. } | RowKind::Group | RowKind::Empty | RowKind::Error => return,
        };
        if !self.reveal(hash, cx) {
            self.notice = Some(Notice::passing(format!(
                "{} 指向的提交 {} 不在图上：图只读最近的一批提交，或者它不在任何分支上",
                row.label,
                text::short_hash(hash),
            )));
            cx.notify();
        }
    }

    /// 选中一个提交并滚到看得见的地方。不在图上时返回 false。
    fn reveal(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let Load::Loaded(model) = &self.load else {
            return false;
        };
        // 收进 SVN 节点的本地提交不在图上：滚到收着它的节点，详情照样看它自己
        let owner = model.delivered(id).map_or(id, |(_, owner)| owner);
        let Some(ix) = model.row_of(owner) else {
            return false;
        };
        let id = match model.commits.get(ix) {
            Some(c) if owner == id => c.id.clone(),
            _ => id.to_string(),
        };
        self.show_page(Page::Commits, cx);
        self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        self.select(&id, cx);
        cx.notify();
        true
    }

    fn show_stash(&mut self, hash: &str, cx: &mut Context<Self>) {
        let commit = self.sidebar.read(cx).stash(hash).map(stash_commit);
        let (Some(commit), Some(repo)) = (commit, self.repo_path()) else {
            return;
        };
        if self.selected.as_deref() != Some(hash) {
            let subject = Subject {
                stash: true,
                ..Subject::new(commit)
            };
            self.show_commit(repo, subject, cx);
        }
    }

    /// 在图上点的：侧边栏里亮着的那行不再是正在看的。
    fn pick(&mut self, id: &str, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |sidebar, cx| sidebar.unlight(cx));
        self.drop_passing_notice(cx);
        self.follow = None;
        self.select(id, cx);
    }

    /// 按 id 选，不按行号：点下去到处理之间图可能刚刷新过，同一行已经是别的提交。
    fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        let Load::Loaded(model) = &self.load else {
            return;
        };
        if self.selected.as_deref() == Some(id) {
            return;
        }
        let (Some(subject), Some(repo)) = (subject(model, id), self.repo.to_str()) else {
            return;
        };
        let repo = repo.to_string();
        self.show_commit(repo, subject, cx);
    }

    fn show_commit(&mut self, repo: String, subject: Subject, cx: &mut Context<Self>) {
        self.selected = Some(subject.commit.id.clone());
        self.detail
            .update(cx, |detail, cx| detail.show(repo, subject, cx));
        cx.notify();
    }

    /// 仓库停在合并、rebase 的半路。
    fn halfway(&self, cx: &App) -> bool {
        let state = self.local.read(cx).operation();
        state.is_some_and(|(state, _)| state != "normal")
    }

    /// 命令窗口里和这个仓库有关的条目。
    fn palette_entries(&self, cx: &App) -> Vec<jkk_view::shell::palette::Entry> {
        let sidebar = self.sidebar.read(cx);
        let (Load::Loaded(model), Some(caps)) = (&self.load, sidebar.capabilities()) else {
            return Vec::new();
        };
        let head = sidebar.head();
        scope_entries(&Scope {
            refs: sidebar.refs(),
            head: head.as_deref(),
            worktrees: sidebar.worktrees(),
            path: self.repo.to_str().unwrap_or_default(),
            caps,
            busy: self.checking || self.syncing().is_some(),
            svn: self.svn_ready(cx),
            svn_check: check_blocked(&self.svn_state.facts),
            svn_extend: extend_blocked(&self.svn_state.facts),
            unborn: model.head.is_none(),
            commands: &self.commands.read(cx).list,
        })
    }

    fn below(&self, window: &Window) -> bool {
        self.detail_below
            .unwrap_or_else(|| f32::from(window.viewport_size().width) < SIDE_BY_SIDE_FROM)
    }

    /// 在图上定位；不在图上就留在原地，说明原因。
    fn reveal_or_say(&mut self, id: &str, what: &str, cx: &mut Context<Self>) {
        self.drop_passing_notice(cx);
        if !self.reveal(id, cx) {
            self.notice = Some(Notice::passing(format!(
                "{what} {} 不在图上：图只读最近的一批提交",
                text::short_hash(id)
            )));
            cx.notify();
        }
    }

    /// 能撤销、能再试的，一条一行。
    fn offer_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let head = self.sidebar.read(cx).head();
        self.offers
            .iter()
            .enumerate()
            .map(|(ix, offer)| {
                let (redo, gone) = (offer.op.clone(), offer.op.clone());
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px_3()
                    .py(px(4.))
                    .border_b_1()
                    .border_color(rgb(theme::BORDER))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(offer.text(head.as_deref())),
                    )
                    .child(
                        div()
                            .id(("offer", ix))
                            .flex_none()
                            .px(px(8.))
                            .rounded_sm()
                            .bg(rgb(theme::RAISED))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
                            .child(offer.label())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.start(redo.clone(), cx);
                            })),
                    )
                    .child(
                        div()
                            .id(("offer-close", ix))
                            .flex_none()
                            .px(px(4.))
                            .cursor_pointer()
                            .text_color(rgb(theme::META))
                            .hover(|s| s.text_color(rgb(theme::FG)))
                            .child("关闭")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.offers.retain(|o| o.op != gone);
                                cx.notify();
                            })),
                    )
            })
            .collect()
    }

    fn notice_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let notice = self.notice.as_ref()?;
        Some(
            div()
                .flex_none()
                .flex()
                .items_start()
                .gap(px(8.))
                .px_3()
                .py(px(4.))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .child(
                    div()
                        .id("notice")
                        .flex_1()
                        .min_w_0()
                        // git 会逐个列出挡路的文件，可能很长
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .text_color(rgb(if notice.good { theme::FG } else { theme::ERROR }))
                        .child(notice.text.clone()),
                )
                .child(
                    div()
                        .id("notice-close")
                        .flex_none()
                        .px(px(4.))
                        .cursor_pointer()
                        .text_color(rgb(theme::META))
                        .hover(|s| s.text_color(rgb(theme::FG)))
                        .child("关闭")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        })),
                ),
        )
    }

    /// Tauri 版 `laneCount = Math.max(1, ...lanes) + 1`（GraphView.tsx）：至少两列宽，
    /// 单车道仓库的文字也从 48px 起，和 Tauri 版对齐。
    fn graph_width(model: &GraphModel) -> f32 {
        model.lane_count.clamp(2, MAX_VISIBLE_LANES) as f32 * LANE_WIDTH
    }

    fn row(&self, model: &GraphModel, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let graph_w = Self::graph_width(model);
        let row_id: SharedString = match model.commits.get(ix) {
            Some(c) => c.id.clone().into(),
            None => ix.to_string().into(),
        };
        let is_workdir = ix == 0 && model.head.is_some();
        let selected = model
            .commits
            .get(ix)
            .is_some_and(|c| self.selected.as_deref() == Some(c.id.as_str()));
        let colors = row_colors(selected);
        let seen = self.svn_state.seen();
        let standing = paint::standing(model, ix, seen.as_ref());
        let missed = self.search.misses(ix) && !selected;
        let base = div()
            // 用提交 id 认行：按下到松开之间刷新了，也不会把点击算到新来的提交头上
            .id(row_id)
            .h(px(ROW_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(graph_w + 8.))
            .when(missed, |d| d.opacity(0.35))
            .when(
                standing == Standing::ToUpdate && !missed && !selected,
                |d| d.opacity(0.6),
            )
            .when_some(colors.bg, |d, bg| d.bg(rgba(bg)))
            .hover(|s| s.bg(rgba(colors.hover_bg)));
        let Some(c) = model.commits.get(ix) else {
            return base.into_any_element();
        };
        if is_workdir {
            return base
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.go_to(Page::Changes, cx)))
                .child(
                    div()
                        .text_color(rgb(match self.local.read(cx).count() {
                            Some(0) => theme::META,
                            _ => theme::WARN,
                        }))
                        .child(workdir_label(self.local.read(cx).count())),
                )
                .into_any_element();
        }

        let base = base.cursor_pointer().on_click(cx.listener({
            let id = c.id.clone();
            move |this, _, _, cx| this.pick(&id, cx)
        }));

        let lane = model.rows.get(ix).map(|r| r.lane).unwrap_or(0);
        let lane_rgb = lane_color(lane);
        let is_head = model.is_head(ix);
        let summary: SharedString = text::summary_line(&c.message).to_string().into();

        let mut pills = div()
            .flex()
            .flex_shrink(1.)
            .min_w_0()
            .gap_1()
            .overflow_hidden();
        if model.is_detached_head(ix) {
            pills = pills.child(
                pill("HEAD".into())
                    .bg(rgb(theme::FG))
                    .text_color(rgb(theme::BG))
                    .font_weight(FontWeight::BOLD),
            );
        }
        let head = self.sidebar.read(cx).head();
        for p in build_ref_pills(model.pill_refs(ix)) {
            let solid = p.kind == "branch" && head.as_deref() == Some(p.label);
            let label = p.label.to_string();
            let el = match p.kind {
                // 当前分支的标签是实心的，一眼就找得到
                "branch" if solid => pill(label.into())
                    .bg(rgb(lane_rgb))
                    .border_l_4()
                    .border_color(rgb(lane_rgb))
                    .text_color(rgb(theme::BG))
                    .font_weight(FontWeight::BOLD),
                "branch" => pill(label.into())
                    .bg(rgba(lane_tint(lane_rgb, theme::PILL_TINT)))
                    .border_l_4()
                    .border_color(rgb(lane_rgb))
                    .text_color(rgb(theme::FG)),
                "tag" => pill(label.into())
                    .bg(rgba(theme::TAG_BG))
                    .border_1()
                    .border_color(rgb(theme::TAG_BORDER))
                    .text_color(rgb(theme::TAG)),
                _ => pill(label.into())
                    .bg(rgb(theme::RAISED))
                    .text_color(rgb(theme::MID))
                    .font_weight(FontWeight::NORMAL),
            };
            // \u{FE0E}：按文本字形画，别画成彩色 emoji
            let el = el.when(!p.remotes.is_empty(), |d| {
                d.child(
                    div()
                        .ml(px(5.))
                        .opacity(0.75)
                        .font_weight(FontWeight::NORMAL)
                        .child("\u{2601}\u{FE0E}"),
                )
            });
            let pr = self.prs.badge(p.key, &c.id);
            let el = el.children(pr.as_ref().map(|b| {
                div()
                    .ml(px(5.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(!solid, |d| d.text_color(rgb(sidebar::pr_color(b.variant))))
                    .child(b.label.clone())
            }));
            let el = el.when(p.gone_upstream.is_some(), |d| {
                d.child(
                    div()
                        .ml(px(5.))
                        .opacity(0.75)
                        .text_size(px(10.))
                        .font_weight(FontWeight::NORMAL)
                        .child("上游已删"),
                )
            });
            // 名字可能缩短了，悬停看全名
            let tips: Vec<String> = std::iter::once(p.label.to_string())
                .chain(pr.map(|b| b.tooltip))
                .chain(p.gone_upstream.map(gone_upstream_tooltip))
                .collect();
            let el = if self.menu.is_open() {
                el.into_any_element()
            } else {
                let tip = SharedString::from(tips.join("\n\n"));
                el.id(SharedString::from(format!("pill-{}", p.key)))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .into_any_element()
            };
            pills = pills.child(el);
        }

        let mut date = match model.svn.get(&c.id) {
            Some(svn) => text::svn_date_text(c, svn, &self.tz),
            None => text::commit_date_text(c, &self.tz),
        };
        if self.columns == Columns::Day {
            date = date.split(' ').next().unwrap_or_default().to_string();
        }
        let pending = self.sidebar.read(cx).is_pending(&c.id);
        base.when(pending, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("pending-{ix}")))
                    .flex_none()
                    .mr(px(-3.))
                    .text_color(rgb(theme::ACCENT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("↑")
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("还没推送到上游")
                            .build(window, cx)
                    }),
            )
        })
        .when(c.local_only, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("local-only-{ix}")))
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(3.))
                    .bg(rgb(theme::WARN_BG))
                    .text_color(rgb(theme::FG))
                    .text_size(px(10.))
                    .line_height(px(16.))
                    .child("仅本地")
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(
                            "一直留在你的分支上，按组提交时不参与",
                        )
                        .build(window, cx)
                    }),
            )
        })
        .child(
            div()
                // 挤的时候说明先让：完整的说明右边就有，分支名只在这儿
                .flex_shrink(4.)
                .min_w(px(72.))
                .truncate()
                .when(is_head, |d| {
                    d.font_weight(FontWeight::BOLD).text_color(rgb(theme::FG))
                })
                .child(summary),
        )
        .children(self.merge_badge(ix))
        .children(model.mixed_label(ix).map(|label| {
            div()
                .flex_shrink(2.)
                .min_w_0()
                .truncate()
                .text_size(px(11.))
                .text_color(rgb(colors.meta))
                .child(label)
        }))
        .child(pills)
        .children(standing_tag(ix, standing))
        .child(
            div()
                .ml_auto()
                .flex_none()
                .flex()
                .gap(px(12.))
                .pr(px(8.))
                .text_size(px(11.))
                .text_color(rgb(colors.meta))
                .when(
                    matches!(self.columns, Columns::All | Columns::AuthorAndDate),
                    |d| {
                        d.child(
                            div()
                                .w(px(120.))
                                .truncate()
                                .child(SharedString::from(text::author_text(c))),
                        )
                    },
                )
                .when(self.columns == Columns::All, |d| {
                    d.child(
                        div()
                            .w(px(60.))
                            .font_family(theme::MONO_FONT)
                            .text_color(rgb(colors.hash))
                            .child(SharedString::from(text::short_hash(&c.id))),
                    )
                })
                .child(
                    div()
                        .w(px(if self.columns == Columns::Day {
                            72.
                        } else {
                            140.
                        }))
                        .child(SharedString::from(date)),
                ),
        )
        .test_support()
        .context_menu(self.commit_menu(c.id.clone(), cx))
        .into_any_element()
    }

    fn graph(&self, model: &Rc<GraphModel>, cx: &mut Context<Self>) -> AnyElement {
        let graph_w = Self::graph_width(model);
        let paint_model = model.clone();
        let seen = self.svn_state.seen();
        let scroll = self.scroll.clone();
        div()
            .id("graph-area")
            .track_focus(&self.graph_focus)
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    "graph",
                    // 混合仓库底下多一行：往前翻 SVN 历史
                    model.len() + usize::from(model.is_hybrid()),
                    cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                        let Load::Loaded(model) = &this.load else {
                            return Vec::new();
                        };
                        let model = model.clone();
                        let row = |ix| match ix {
                            ix if ix == model.len() => {
                                this.svn_footer(Self::graph_width(&model) + 8., cx)
                            }
                            ix => this.row(&model, ix, cx),
                        };
                        range.map(row).collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
            .child(measure::width_probe(
                cx.weak_entity(),
                |this: &mut Self, width| {
                    let columns = Columns::fit(width);
                    let columns = std::mem::replace(&mut this.columns, columns) != columns;
                    // 列表在它前面，这时已经滚到位了
                    this.look_for_merge() || columns
                },
            ))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        // offset.y 是内容相对视口的位移，向下滚时为负
                        let scroll_top = -f32::from(scroll.0.borrow().base_handle.offset().y);
                        let seen = seen.as_ref();
                        paint::paint_graph(&paint_model, bounds, scroll_top, seen, window);
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .w(px(graph_w))
                .h_full(),
            )
            .children(self.merge_jump(cx))
            .into_any_element()
    }
}

fn pill(label: SharedString) -> Div {
    div()
        // 放不下时先缩名字，缩到认不出再让外层切掉
        .flex_shrink(1.)
        .min_w(px(44.))
        .flex()
        .items_center()
        .gap_1()
        .px(px(7.))
        .py(px(1.))
        .rounded(px(3.))
        .text_size(px(11.))
        .line_height(px(16.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(div().min_w_0().truncate().child(label))
}

fn centered(message: impl Into<SharedString>, color: u32) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(color))
        .child(div().max_w(px(720.)).px(px(24.)).child(message.into()))
        .into_any_element()
}

impl Render for JkkWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "scroll-bench")]
        self.bench_tick(window, cx);

        self.find_merge();
        let mut notice = self.notice_bar(cx);
        let body = match &self.load {
            Load::Loading => centered("正在读取提交历史…", theme::META),
            Load::Failed(msg) => centered(format!("打不开这个仓库：{msg}"), theme::ERROR),
            Load::Setup(setup) => setup.clone().into_any_element(),
            Load::Loaded(model) => {
                let state = GraphState {
                    path: self.repo.to_str(),
                    loading: false,
                    head_hash: model.head.as_deref().unwrap_or(""),
                    commit_count: model.commits.len(),
                };
                let model = model.clone();
                // v_resizable 的面板是横向 flex，图要自己撑满宽高
                let graph = div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(self.search_bar(cx))
                    .child(match unborn_graph_hint(state) {
                        Some(hint) => centered(hint, theme::META),
                        None => self.graph(&model, cx),
                    });
                let main = match self.page {
                    Page::Changes => self.local.clone().into_any_element(),
                    Page::File => div()
                        .size_full()
                        .children(self.history.clone())
                        .into_any_element(),
                    Page::Commits => {
                        let below = self.below(window);
                        self.detail.update(cx, |detail, _| detail.below = below);
                        let detail = self.detail.clone();
                        if below {
                            let graph = resizable_panel()
                                .size_range(px(80.)..Pixels::MAX)
                                .child(graph);
                            v_resizable("main")
                                .with_state(&self.split.state)
                                .child(graph)
                                .child(self.split.panel(cx).child(detail))
                                .into_any_element()
                        } else {
                            let [left, right] = self.side_by_side.panels();
                            h_resizable("main-side")
                                .with_state(&self.side_by_side.state)
                                .child(left.child(graph))
                                .child(right.child(detail))
                                .into_any_element()
                        }
                    }
                };
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        h_resizable("window")
                            .with_state(&self.side_split.state)
                            .child(
                                self.side_split.panel(cx).child(
                                    div()
                                        .size_full()
                                        .flex()
                                        .flex_col()
                                        .child(self.nav(cx))
                                        .child(
                                            div().flex_1().min_h_0().child(self.sidebar.clone()),
                                        ),
                                ),
                            )
                            // 提示条只占右边：侧边栏跟着上下移的话，双击的第二下会落到别的行
                            .child(
                                resizable_panel().child(
                                    div()
                                        .size_full()
                                        .flex()
                                        .flex_col()
                                        .children(self.svn_bar(cx))
                                        .children(self.operation_bar(cx))
                                        .children(self.driver_bar(cx))
                                        .children(self.svn_rows(cx))
                                        .children(notice.take())
                                        .children(self.offer_rows(cx))
                                        .child(div().flex_1().min_h_0().child(main)),
                                ),
                            ),
                    )
                    .into_any_element()
            }
        };

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::BG))
            .text_color(rgb(theme::FG))
            .text_size(px(12.))
            .font_family(theme::UI_FONT)
            .child(self.toolbar(cx))
            .children(notice)
            .child(body)
            .child(self.status_bar(cx))
            .children(self.activity_panel(cx))
    }
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    // TortoiseSVN 把同一个 exe 当钩子调起：在单实例之前分流，不然会被转给开着的那个，提交前的检查就没了
    if let Some(code) = jkk_core::engine::tsvn_hook_cli::tsvn_hook_main(args.clone()) {
        std::process::exit(code);
    }
    let args = startup::parse(&args);
    let seeded = prefs_file::seed_dev();
    let (sender, events) = desktop::channel();
    listen_for_later_starts(&args, &sender);
    let logs = prefs_file::logs();
    if let Some(logs) = &logs {
        logging::install(logs);
    }
    if args.perf {
        let logs = logs.ok_or_else(|| std::io::Error::other("找不到日志目录"));
        if let Err(e) = logs.and_then(|logs| startup::open_perf(&logs, args.others)) {
            log::warn!("性能记录没有打开：{e}");
        }
    }
    log::info!("{} 启动", startup::title());
    match seeded {
        Ok(0) => {}
        Ok(n) => log::info!("从安装版带过来 {n} 份配置"),
        Err(e) => log::warn!("没能从安装版带过来配置：{e}"),
    }
    let repo = args.repo;
    application().with_assets(icons::AppAssets).run(move |cx| {
        gpui_kit::init(cx);
        // 只有深色一套（`theme.rs`），控件的主题也要跟着固定，不随系统变
        Theme::change(ThemeMode::Dark, None, cx);
        Theme::update(cx, |t| {
            t.colors.background = rgb(theme::BG).into();
            t.colors.foreground = rgb(theme::FG).into();
            t.colors.input = rgb(theme::BORDER).into();
            t.colors.ring = rgb(theme::ACCENT).into();
            t.colors.border = rgb(theme::BORDER).into();
            t.colors.popover = rgb(theme::RAISED).into();
            t.colors.popover_foreground = rgb(theme::FG).into();
            t.colors.accent = rgb(theme::RAISED_HOVER).into();
            t.colors.accent_foreground = rgb(theme::FG).into();
            t.colors.primary = rgb(theme::ACCENT).into();
            t.colors.primary_foreground = rgb(theme::ON_ACCENT).into();
            t.colors.button_primary = rgb(theme::ACCENT).into();
            t.colors.button_primary_hover = rgb(theme::ACCENT_HOVER).into();
            t.colors.button_primary_active = rgb(theme::ACCENT).into();
            t.colors.button_primary_foreground = rgb(theme::ON_ACCENT).into();
            t.mono_font_family = theme::MONO_FONT.into();
            t.mono_font_size = px(12.);
            // 常显：滚动时才出现的话，被截断的长说明看不出下面还有内容
            t.scrollbar_mode = ScrollbarMode::Always;
        });
        let bounds = Bounds::centered(None, size(px(1400.), px(900.)), cx);
        let options = WindowOptions {
            #[cfg(not(feature = "scroll-bench"))]
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            // 最大化：像素越多越吃力，也与原型那次的测法一致
            #[cfg(feature = "scroll-bench")]
            window_bounds: Some(WindowBounds::Maximized(bounds)),
            #[cfg(feature = "scroll-bench")]
            inactive_frame_interval: None,
            ..Default::default()
        };
        let opening = open_window(options, cx, move |window, cx| {
            cx.new(|cx| shell::Shell::new(repo, window, cx))
        });
        cx.spawn(async move |cx| {
            let (window, shell) = match opening.await {
                Ok(opened) => opened,
                Err(e) => {
                    log::error!("打不开窗口：{e:#}");
                    fatal::exit_with_error(&format!("打不开窗口：{e:#}"))
                }
            };
            // 测帧率时不要有别的动静
            if cfg!(feature = "scroll-bench") {
                return;
            }
            // 不在更新界面的途中建：建托盘、注册快捷键会当场派窗口消息
            let native = desktop::native(&sender);
            cx.update(|cx| desktop::start(window, shell.downgrade(), native, events, cx));
        })
        .detach();
        cx.on_window_closed(|cx, _| cx.quit()).detach();
    });
}

/// 已经开着一个时，把参数交过去就退出。
#[cfg(windows)]
fn listen_for_later_starts(args: &startup::Args, sender: &desktop::Sender) {
    use single_instance::{claim, name, Claim, Handover};
    if cfg!(any(debug_assertions, feature = "scroll-bench")) {
        return;
    }
    let repo = args.repo.as_ref();
    let handover = Handover {
        repo: repo.map(|p| p.to_string_lossy().into_owned()),
        perf: args.perf,
    };
    match claim(&name(prefs_file::APP_DIR), &handover) {
        Claim::First(pipe) => {
            let sender = sender.clone();
            pipe.listen(move |handover| sender.send(desktop::Event::Started(handover)));
        }
        Claim::HandedOver => std::process::exit(0),
        // 日志还没开始记，这里没处说；多开一个比打不开好
        Claim::Alone => {}
        Claim::Stuck(e) => fatal::exit_with_error(&format!(
            "jkk 已经在运行，但没有回应。请从任务栏或托盘打开它；它是以管理员身份运行的话，也会这样。\n\n{e}"
        )),
    }
}

#[cfg(not(windows))]
fn listen_for_later_starts(_: &startup::Args, _: &desktop::Sender) {}

#[cfg(test)]
mod row_color_tests {
    use super::row_colors;

    #[test]
    fn selected_row_differs_from_hovered_row() {
        let selected = row_colors(true);
        assert!(selected.bg.is_some());
        assert_ne!(selected.bg, Some(row_colors(false).hover_bg));
        assert_eq!(row_colors(false).bg, None);
    }

    /// GPUI 的悬停样式会盖过平时的底色：选中行被悬停时也要保持选中的颜色。
    #[test]
    fn selected_row_keeps_its_color_when_hovered() {
        let selected = row_colors(true);
        assert_eq!(selected.bg, Some(selected.hover_bg));
    }

    #[test]
    fn selected_row_brightens_meta_text() {
        let (selected, normal) = (row_colors(true), row_colors(false));
        assert_ne!(selected.meta, normal.meta);
        assert_ne!(selected.hash, normal.hash);
    }
}
