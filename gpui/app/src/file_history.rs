//! 一个文件的历史与 Blame，占满右边。对应 Tauri 版 `FileHistoryView.tsx`。
//!
//! 只读。历史、SVN 明细、Blame 各占一个 `Task` 字段：换版本时旧任务被替换、随即取消，晚到的结果写不回来。

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use jkk_core::engine::diff::FileDiff;
use jkk_core::engine::file_history::{
    commit_file_diff_with, file_history, FileHistory as Log, FileHistoryEntry,
};
use jkk_core::engine::svn_file_history::{
    svn_file_history, svn_rev_file_diff, GroupSpec, SvnFetchError, SvnRevEntry,
};
use jkk_core::error::GitError;
use jkk_view::diff::prefs::DiffPrefs;
use jkk_view::graph::keep_scroll::kept_scroll_of;
use jkk_view::history::{blame_for_entry, delivered_label, initial_entry, BlameRev, Tab, Target};
use jkk_view::svn::file_log::{Pick, Row, SvnLog};

use crate::blame::{BlameEvent, BlamePane};
use crate::detail::{note, status_style};
use crate::diff_pane::{DiffPane, PrefsStore, Shown};
use crate::panes::{Fixed, Pane};
use crate::prepare::{prepare, server_error, Prepared};
use crate::{text, theme};

const ROW_HEIGHT: f32 = 46.;

pub enum HistoryEvent {
    /// 回到打开之前那一页
    Close,
    /// 在提交图里定位这个提交
    Reveal(String),
    /// 在提交图里定位这个 revision，不在图上就定位收着它的基线
    RevealRevision { rev: u64, baseline: String },
}

enum Read {
    Loading,
    Failed(String),
    Ready(Rc<Log>),
}

pub struct FileHistory {
    repo: String,
    target: Target,
    pub tab: Tab,
    tz: TimeZone,
    log: Read,
    /// 各条基线含的 SVN 提交
    svn: SvnLog,
    /// 列表的行，随 `log` 和 `svn` 重算
    rows: Rc<Vec<Row>>,
    /// 用户点的那条；没点过就按打开时要看的来
    picked: Option<Pick>,
    prefs: DiffPrefs,
    pane: Entity<DiffPane>,
    blame: Entity<BlamePane>,
    split: Pane<Fixed>,
    scroll: UniformListScrollHandle,
    task: Option<Task<()>>,
    svn_task: Option<Task<()>>,
}

impl EventEmitter<HistoryEvent> for FileHistory {}

impl FileHistory {
    pub fn new(
        repo: String,
        target: Target,
        tz: TimeZone,
        prefs_store: Entity<PrefsStore>,
        split: Pane<Fixed>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&prefs_store, |this: &mut Self, store, cx| {
            let prefs = store.read(cx).get();
            let old = std::mem::replace(&mut this.prefs, prefs);
            // 分栏和换行由面板自己换画法
            if old.backend() != prefs.backend()
                || (old.ignore_eol, old.show_invisibles)
                    != (prefs.ignore_eol, prefs.show_invisibles)
            {
                this.show_diff(cx);
            }
        })
        .detach();
        let blame = cx.new(|cx| BlamePane::new(repo.clone(), target.blame.clone(), tz.clone(), cx));
        cx.subscribe(&blame, |this, _, event, cx| match event {
            // 历史里有这个提交就看它的改动，没有就到图上找
            BlameEvent::Commit(id) if this.entry(id).is_some() => {
                this.show_pick(Pick::Commit(id.clone()), cx);
            }
            BlameEvent::Commit(id) | BlameEvent::Reveal(id) => {
                cx.emit(HistoryEvent::Reveal(id.clone()));
            }
            BlameEvent::Revision { rev, baseline } => {
                match this.svn.pick_for(*rev, baseline, this.entries()) {
                    Some(pick) => this.show_pick(pick, cx),
                    None => this.reveal_revision(*rev, baseline, cx),
                }
            }
            BlameEvent::RevealRevision { rev, baseline } => {
                this.reveal_revision(*rev, baseline, cx);
            }
        })
        .detach();
        let mut this = FileHistory {
            repo,
            tab: target.tab,
            target,
            tz,
            log: Read::Loading,
            svn: SvnLog::default(),
            rows: Rc::default(),
            picked: None,
            prefs: prefs_store.read(cx).get(),
            pane: cx.new(|cx| DiffPane::new(prefs_store, cx)),
            blame,
            split,
            scroll: UniformListScrollHandle::new(),
            task: None,
            svn_task: None,
        };
        this.read(cx);
        this.show_tab(this.tab, cx);
        this
    }

    /// 仓库变了。`head`：HEAD 换了提交，历史和 Blame 都要重读；否则只有工作区那一版的 Blame 可能变。
    pub fn changed(&mut self, head: bool, cx: &mut Context<Self>) {
        if head {
            self.read(cx);
        }
        self.blame.update(cx, |blame, cx| blame.changed(head, cx));
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let (repo, path, revs) = (
            self.repo.clone(),
            self.target.path.clone(),
            self.target.revs.clone(),
        );
        let work = cx
            .background_executor()
            .spawn(async move { file_history(&repo, &path, &revs) });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let first = !matches!(this.log, Read::Ready(_));
                let old = this.row_keys();
                this.log = match result {
                    Ok(log) => Read::Ready(Rc::new(log)),
                    Err(e) => Read::Failed(e.message),
                };
                let mut svn = SvnLog::new(this.entries());
                if !this.svn.same_question(&svn) {
                    svn.carry(&this.svn);
                    this.svn = svn;
                    this.svn_task = None;
                    this.load_svn(cx);
                }
                this.lay_out(old);
                let entries = Rc::new(this.entries().to_vec());
                let messages = Rc::new(this.svn.messages());
                this.blame.update(cx, |blame, cx| {
                    blame.entries = entries;
                    blame.messages = messages;
                    cx.notify();
                });
                if first {
                    this.scroll_to_selected();
                }
                this.show_diff(cx);
                cx.notify();
            });
        }));
    }

    /// 去 SVN 取下一页，没取到的从原处再取。
    fn load_svn(&mut self, cx: &mut Context<Self>) {
        let Some(ask) = self.svn.begin() else { return };
        let repo = self.repo.clone();
        let work = cx.background_executor().spawn(async move {
            svn_file_history(&repo, &ask.groups, &ask.hidden, ask.cursor).map_err(Into::into)
        });
        self.svn_task = Some(cx.spawn(async move |this, cx| {
            let page = work.await;
            let _ = this.update(cx, |this, cx| {
                let (old, shown) = (this.row_keys(), this.current());
                this.svn.took(page);
                this.lay_out(old);
                // 打开时的那次定位还没画出来，它认的是行号，行变了要重算
                if this.scroll.0.borrow().deferred_scroll_to_item.is_some() {
                    this.scroll_to_selected();
                }
                if this.current() != shown {
                    this.show_diff(cx);
                }
                let messages = Rc::new(this.svn.messages());
                this.blame.update(cx, |blame, cx| {
                    blame.messages = messages;
                    cx.notify();
                });
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// 每行一个认得出它的键，`None` 是「加载更多」。
    fn row_keys(&self) -> Vec<Option<(String, u64)>> {
        let key = |row: &Row| match self.svn.pick_of(*row, self.entries())? {
            Pick::Commit(id) => Some((id, 0)),
            Pick::Revision { baseline, rev } => Some((baseline, rev)),
        };
        self.rows.iter().map(key).collect()
    }

    /// 列表变了：重排，正看着的那几行不动。
    fn lay_out(&mut self, old: Vec<Option<(String, u64)>>) {
        self.rows = Rc::new(self.svn.rows(self.entries()));
        let list = &self.scroll.0.borrow().base_handle;
        let mut offset = list.offset();
        let top = kept_scroll_of(&old, &self.row_keys(), -f32::from(offset.y), ROW_HEIGHT);
        offset.y = px(-top);
        list.set_offset(offset);
    }

    fn entries(&self) -> &[FileHistoryEntry] {
        match &self.log {
            Read::Ready(log) => &log.entries,
            _ => &[],
        }
    }

    fn entry(&self, id: &str) -> Option<&FileHistoryEntry> {
        self.entries().iter().find(|e| e.id == id)
    }

    /// 从列表里现找，不另存：重读之后原来选中的那条可能不在了。
    fn current(&self) -> Option<Pick> {
        let picked = self.picked.as_ref().and_then(|pick| match pick {
            Pick::Commit(id) => self.entry(id).map(|_| pick.clone()),
            Pick::Revision { baseline, rev } => match self.svn.find(baseline, *rev) {
                Some(_) => Some(pick.clone()),
                // 刚由本地提交代表了，或者它那一组要重新加载
                None => self.svn.pick_for(*rev, baseline, self.entries()),
            },
        });
        picked.or_else(|| {
            let first = initial_entry(self.entries(), &self.target.focus)?;
            Some(Pick::Commit(first.id.clone()))
        })
    }

    /// 选中的 git 提交。选中的是 SVN 提交时为 None。
    pub fn selected(&self) -> Option<&FileHistoryEntry> {
        match self.current()? {
            Pick::Commit(id) => self.entry(&id),
            Pick::Revision { .. } => None,
        }
    }

    fn scroll_to_selected(&self) {
        let pick = self.current();
        let is_it = |row: &Row| self.svn.pick_of(*row, self.entries()) == pick;
        let at = pick.as_ref().and_then(|_| self.rows.iter().position(is_it));
        if let Some(ix) = at {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
    }

    fn pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        let same = self.current().as_ref() == Some(&pick);
        // 一样也要记下：现在显示的可能只是替它顶着的
        self.picked = Some(pick);
        if !same {
            self.show_diff(cx);
            cx.notify();
        }
    }

    fn reveal_revision(&self, rev: u64, baseline: &str, cx: &mut Context<Self>) {
        let baseline = baseline.to_string();
        cx.emit(HistoryEvent::RevealRevision { rev, baseline });
    }

    fn reveal(&self, pick: &Pick, cx: &mut Context<Self>) {
        match pick {
            Pick::Commit(id) => cx.emit(HistoryEvent::Reveal(id.clone())),
            Pick::Revision { baseline, rev } => self.reveal_revision(*rev, baseline, cx),
        }
    }

    fn show_pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        self.pick(pick, cx);
        self.scroll_to_selected();
        self.show_tab(Tab::History, cx);
    }

    fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == Tab::Blame {
            self.blame.update(cx, BlamePane::show);
        }
        cx.notify();
    }

    fn blame_entry(&mut self, rev: BlameRev, cx: &mut Context<Self>) {
        self.blame.update(cx, |blame, cx| blame.look_at(rev, cx));
        self.show_tab(Tab::Blame, cx);
    }

    fn show_diff(&mut self, cx: &mut Context<Self>) {
        if let Some(Pick::Revision { baseline, rev }) = self.current() {
            return self.show_revision_diff(&baseline, rev, cx);
        }
        let Some(entry) = self.selected() else {
            self.pane.update(cx, |pane, cx| pane.clear(cx));
            return;
        };
        let (id, path, old) = (entry.id.clone(), entry.path.clone(), entry.old_path.clone());
        let repo = self.repo.clone();
        let key = id.clone();
        let read = move |prefs: &DiffPrefs| {
            let data = commit_file_diff_with(&repo, &id, &path, old.as_deref(), &prefs.backend())
                .map_err(|e| e.message)?;
            prepare_found(data.files.iter().find(|f| f.path == path), prefs)
        };
        self.pane
            .update(cx, |pane, cx| pane.show(key, Shown::default(), read, cx));
    }

    /// 一个 SVN 提交对这个文件的改动，前后两版从服务器读。
    fn show_revision_diff(&mut self, baseline: &str, rev: u64, cx: &mut Context<Self>) {
        let Some((group, _)) = self.svn.find(baseline, rev) else {
            return;
        };
        let GroupSpec { path, file_rev, .. } = group.clone();
        let repo = self.repo.clone();
        let read = move |prefs: &DiffPrefs| {
            let data = svn_rev_file_diff(&repo, &path, file_rev, rev, &prefs.backend());
            let again = |e| format!("{}点别的再点回来会再读一次。", server_error(&e));
            prepare_found(data.map_err(again)?.files.first(), prefs)
        };
        let key = format!("svn:{baseline}:{rev}");
        self.pane
            .update(cx, |pane, cx| pane.show(key, Shown::default(), read, cx));
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let count = match &self.log {
            Read::Ready(log) => {
                let more = if log.truncated { "+" } else { "" };
                format!("历史 {}{more}", log.entries.len())
            }
            _ => "历史".to_string(),
        };
        let tab = |id: &'static str, label: String, tab: Tab, cx: &mut Context<Self>| {
            let on = self.tab == tab;
            button(id, label)
                .when(on, |d| d.bg(rgb(theme::RAISED)).text_color(rgb(theme::FG)))
                .on_click(cx.listener(move |this, _, _, cx| this.show_tab(tab, cx)))
        };
        div()
            .flex_none()
            .h(px(38.))
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(10.))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(
                button("history-back", "← 返回")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(HistoryEvent::Close)))
                    .test_support(),
            )
            .child(tab("history-tab", count, Tab::History, cx))
            .child(tab("blame-tab", "Blame".into(), Tab::Blame, cx))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .pl(px(8.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.target.path.clone()),
            )
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        match *self.rows.get(ix)? {
            Row::Entry(at) => Some(self.entry_row(ix, self.entries().get(at)?, cx)),
            Row::Revision(group, at) => {
                let (group, entry) = self.svn.at(group, at)?;
                Some(self.revision_row(ix, group, entry, cx))
            }
            Row::More => Some(self.more_row(cx)),
        }
    }

    /// 一行的外框和点击。
    fn frame(&self, ix: usize, pick: Pick, cx: &mut Context<Self>) -> Stateful<Div> {
        let on = self.current().as_ref() == Some(&pick);
        div()
            .id(("history-row", ix))
            .h(px(ROW_HEIGHT))
            .w_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(3.))
            .pl(px(10.))
            .pr(px(16.))
            .cursor_pointer()
            .when(on, |d| d.bg(rgba(theme::SELECTED_BG)))
            .when(!on, |d| d.hover(|s| s.bg(rgba(theme::HOVER_BG))))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                // 两下之间列表重读过的话，第二下落在别的提交上：只当单击
                let again = this.current().as_ref() == Some(&pick);
                if event.click_count() == 2 && again {
                    this.reveal(&pick, cx);
                } else {
                    this.pick(pick.clone(), cx);
                }
            }))
    }

    fn revision_row(
        &self,
        ix: usize,
        group: &GroupSpec,
        entry: &SvnRevEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pick = Pick::Revision {
            baseline: group.id.clone(),
            rev: entry.rev,
        };
        let on = self.current().as_ref() == Some(&pick);
        let meta = if on { theme::MID } else { theme::META };
        let time = text::svn_time_text(&entry.date, &self.tz);
        let author = text::svn_author(&entry.author);
        let tip = SharedString::from(format!(
            "r{} {}\n{author} · {time}\n双击在提交图中定位",
            entry.rev,
            entry.message.trim()
        ));
        self.frame(ix, pick, cx)
            // 缩进一格：这些是上面那条基线带进来的
            .pl(px(48.))
            .child(
                div()
                    .w_full()
                    .truncate()
                    .child(revision_title(&entry.message)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .text_size(px(11.))
                    .text_color(rgb(meta))
                    .child(
                        div()
                            .flex_none()
                            .font_family(theme::MONO_FONT)
                            .text_color(rgb(theme::ACCENT))
                            .child(format!("r{}", entry.rev)),
                    )
                    .child(div().min_w_0().truncate().child(author))
                    .child(div().flex_none().child(day(&time))),
            )
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .test_support()
            .into_any_element()
    }

    fn more_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = if self.svn.error.is_some() {
            "再取一次 SVN 明细"
        } else {
            "加载更多 SVN 提交"
        };
        let button = button("svn-more", label)
            .bg(rgb(theme::RAISED))
            .on_click(cx.listener(|this, _, _, cx| this.load_svn(cx)))
            .test_support();
        let loading = self.svn.loading;
        let waiting = div()
            .text_color(rgb(theme::META))
            .child("正在读取 SVN 日志…");
        div()
            .h(px(ROW_HEIGHT))
            .pl(px(48.))
            .flex()
            .items_center()
            .when(!loading, |d| d.child(button))
            .when(loading, |d| d.child(waiting))
            .into_any_element()
    }

    fn entry_row(&self, ix: usize, entry: &FileHistoryEntry, cx: &mut Context<Self>) -> AnyElement {
        let pick = Pick::Commit(entry.id.clone());
        let on = self.current().as_ref() == Some(&pick);
        let (mark, color) = status_style(&entry.status);
        let meta = if on { theme::MID } else { theme::META };
        let time = text::time_text(entry.time, &self.tz);
        let mut tip = format!(
            "{}\n{} · {time}\n{}",
            entry.subject, entry.author, entry.path
        );
        if let Some(old) = &entry.old_path {
            tip = format!("{tip}\n原来是 {old}");
        }
        let tip = SharedString::from(tip + "\n双击在提交图中定位");
        let delivered = entry.svn.as_ref().and_then(|s| s.delivered.as_ref());
        // 基线不会有交付状态，两样不会同时出现
        let note = delivered_label(delivered).or_else(|| self.svn.status(&entry.id));
        self.frame(ix, pick, cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(13.))
                            .rounded(px(2.))
                            .bg(rgb(color))
                            .text_color(rgb(theme::BG))
                            .text_size(px(10.))
                            .line_height(px(13.))
                            .font_weight(FontWeight::BOLD)
                            .text_center()
                            .child(mark),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(entry.subject.clone()),
                    )
                    .children(note.map(|t| {
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(rgb(meta))
                            .child(t)
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .pl(px(20.))
                    .text_size(px(11.))
                    .text_color(rgb(meta))
                    .child(
                        div()
                            .flex_none()
                            .font_family(theme::MONO_FONT)
                            .child(text::short_hash(&entry.id)),
                    )
                    .child(div().min_w_0().truncate().child(entry.author.clone()))
                    .child(div().flex_none().child(day(&time)))
                    .children(entry.old_path.as_ref().map(|old| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(theme::MERGED))
                            .child(format!("← {old}"))
                    })),
            )
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .test_support()
            .into_any_element()
    }

    fn list(&self, log: &Rc<Log>, cx: &mut Context<Self>) -> Div {
        let list = uniform_list(
            "file-history",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.filter_map(|ix| this.row(ix, cx)).collect::<Vec<_>>()
            }),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list.track_scroll(&self.scroll).size_full())
                    .vertical_scrollbar(&self.scroll),
            )
            .when(log.truncated, |d| {
                d.child(note(format!("只列出最近 {} 条", log.entries.len())))
            })
    }

    /// 选中那条的标题，和对它能做的事。
    fn entry_bar(&self, entry: &FileHistoryEntry, cx: &mut Context<Self>) -> Div {
        let id = entry.id.clone();
        let blame = blame_for_entry(entry);
        let tip = if entry.status == "deleted" {
            "Blame 删除之前的那一版"
        } else {
            "Blame 这个提交里的这一版"
        };
        div()
            .flex_none()
            .h(px(34.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .child(
                div()
                    .flex_none()
                    .font_family(theme::MONO_FONT)
                    .text_color(rgb(theme::META))
                    .child(text::short_hash(&id)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(entry.subject.clone()),
            )
            .children(blame.map(|rev| {
                button("entry-blame", "Blame 这一版")
                    .bg(rgb(theme::RAISED))
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.blame_entry(rev.clone(), cx)))
            }))
            .child(
                button("entry-reveal", "在提交图中定位")
                    .bg(rgb(theme::RAISED))
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(HistoryEvent::Reveal(id.clone()))),
                    ),
            )
    }

    /// 选中的是 SVN 提交时的标题。它不是 git 提交，没有「Blame 这一版」。
    fn revision_bar(&self, pick: Pick, rev: u64, message: &str, cx: &mut Context<Self>) -> Div {
        div()
            .flex_none()
            .h(px(34.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .child(
                div()
                    .flex_none()
                    .font_family(theme::MONO_FONT)
                    .text_color(rgb(theme::ACCENT))
                    .child(format!("r{rev}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(revision_title(message)),
            )
            .child(
                button("entry-reveal", "在提交图中定位")
                    .bg(rgb(theme::RAISED))
                    .on_click(cx.listener(move |this, _, _, cx| this.reveal(&pick, cx)))
                    .test_support(),
            )
    }

    fn bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let pick = self.current()?;
        if let Pick::Revision { baseline, rev } = &pick {
            let (_, entry) = self.svn.find(baseline, *rev)?;
            return Some(self.revision_bar(pick.clone(), *rev, &entry.message, cx));
        }
        self.selected().map(|entry| self.entry_bar(entry, cx))
    }

    fn history_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let log = match &self.log {
            Read::Loading => return note("正在读取文件历史…"),
            Read::Failed(e) => return note(format!("读取文件历史失败：{e}")),
            Read::Ready(log) if log.entries.is_empty() => {
                return note("没有找到改动过这个文件的提交（可能还没提交过）")
            }
            Read::Ready(log) => log,
        };
        // 不说的话会默默选中最新一条，看着像打开错了
        let missing = self
            .target
            .focus
            .first()
            .filter(|_| !self.target.focus.iter().any(|id| self.entry(id).is_some()));
        let missing = missing.map(|id| {
            note(format!(
                "打开时的提交 {} 不在下面：只在合并时改动它的合并提交不会列出来，它改名之前的历史有时也追不到",
                text::short_hash(id)
            ))
        });
        let bar = self.bar(cx);
        let failed = self.svn.error.as_ref().map(|e| {
            let why = svn_error(e);
            note(format!("没取到 SVN 明细：{why}基线条目照常能看。"))
        });
        let diff = div()
            .size_full()
            .flex()
            .flex_col()
            .children(bar)
            .child(div().flex_1().min_h_0().child(self.pane.clone()));
        let list = self.split.panel(cx).child(self.list(log, cx));
        let split = h_resizable("file-history-split").with_state(&self.split.state);
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(missing)
            .children(failed)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(split.child(list).child(resizable_panel().child(diff))),
            )
            .into_any_element()
    }

    /// 列表从上到下写的是什么，给测试看。
    #[cfg(test)]
    pub fn listed(&self) -> Vec<String> {
        let line = |row: &Row| match *row {
            Row::Entry(at) => {
                let e = &self.entries()[at];
                let note = self.svn.status(&e.id);
                [e.subject.clone(), note.unwrap_or_default()].join("|")
            }
            Row::Revision(g, at) => {
                let (_, e) = self.svn.at(g, at).unwrap();
                format!("r{} {}", e.rev, revision_title(&e.message))
            }
            Row::More => "more".to_string(),
        };
        self.rows.iter().map(line).collect()
    }

    #[cfg(test)]
    pub fn picked_revision(&self) -> Option<u64> {
        match self.current()? {
            Pick::Revision { rev, .. } => Some(rev),
            Pick::Commit(_) => None,
        }
    }

    #[cfg(test)]
    pub fn pane_text(&self, cx: &App) -> String {
        self.pane.read(cx).text()
    }

    #[cfg(test)]
    pub fn svn_failure(&self) -> Option<String> {
        self.svn.error.as_ref().map(|e| e.code.clone())
    }

    #[cfg(test)]
    pub fn blame_pane(&self) -> Entity<BlamePane> {
        self.blame.clone()
    }
}

/// SVN 没查成的原因，一句话，带句号。
pub fn svn_error(e: &SvnFetchError) -> String {
    server_error(&GitError::new(&e.code, e.message.clone()))
}

fn revision_title(message: &str) -> String {
    let title = message.trim().lines().next().unwrap_or_default();
    if title.is_empty() {
        "（没有提交说明）".to_string()
    } else {
        title.to_string()
    }
}

fn prepare_found(file: Option<&FileDiff>, prefs: &DiffPrefs) -> Result<Prepared, String> {
    match file {
        Some(file) => prepare(file, prefs),
        None if prefs.ignore_whitespace => Ok(Prepared::Note(
            "没有文本改动（忽略空白开着，只改了空白的不显示）",
        )),
        None => Ok(Prepared::Note("没有文本改动")),
    }
}

/// 只留日期，去掉钟点。
pub fn day(time: &str) -> String {
    time.split(' ').next().unwrap_or(time).to_string()
}

pub fn button(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(24.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(rgb(theme::MID))
        .hover(|s| s.bg(rgb(theme::RAISED_HOVER)).text_color(rgb(theme::FG)))
        .child(label.into())
}

impl Render for FileHistory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match self.tab {
            Tab::History => self.history_page(cx),
            Tab::Blame => self.blame.clone().into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.header(cx))
            .child(div().flex_1().min_h_0().child(page))
    }
}
