//! 一个文件的历史与 Blame，占满右边。对应 Tauri 版 `FileHistoryView.tsx`，SVN 的部分等阶段 4。
//!
//! 只读。历史、Blame 各占一个 `Task` 字段：换版本时旧任务被替换、随即取消，晚到的结果写不回来。

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::resizable::{h_resizable, resizable_panel, ResizableState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use jkk_core::engine::file_history::{
    commit_file_diff_with, file_history, FileHistory as Log, FileHistoryEntry,
};
use jkk_view::diff::prefs::DiffPrefs;
use jkk_view::history::{blame_for_entry, delivered_label, initial_entry, BlameRev, Tab, Target};

use crate::blame::{BlameEvent, BlamePane};
use crate::detail::{note, status_style};
use crate::diff_pane::{DiffPane, PrefsStore, Shown};
use crate::prepare::{prepare, Prepared};
use crate::{text, theme};

const ROW_HEIGHT: f32 = 46.;

pub enum HistoryEvent {
    /// 回到打开之前那一页
    Close,
    /// 在提交图里定位这个提交
    Reveal(String),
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
    /// 用户点的那条；没点过就按打开时要看的来
    picked: Option<String>,
    prefs: DiffPrefs,
    pane: Entity<DiffPane>,
    blame: Entity<BlamePane>,
    split: Entity<ResizableState>,
    scroll: UniformListScrollHandle,
    task: Option<Task<()>>,
}

impl EventEmitter<HistoryEvent> for FileHistory {}

impl FileHistory {
    pub fn new(
        repo: String,
        target: Target,
        tz: TimeZone,
        prefs_store: Entity<PrefsStore>,
        split: Entity<ResizableState>,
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
            BlameEvent::Commit(id) if this.entry(id).is_some() => this.show_entry(id.clone(), cx),
            BlameEvent::Commit(id) | BlameEvent::Reveal(id) => {
                cx.emit(HistoryEvent::Reveal(id.clone()));
            }
        })
        .detach();
        let mut this = FileHistory {
            repo,
            tab: target.tab,
            target,
            tz,
            log: Read::Loading,
            picked: None,
            prefs: prefs_store.read(cx).get(),
            pane: cx.new(|cx| DiffPane::new(prefs_store, cx)),
            blame,
            split,
            scroll: UniformListScrollHandle::new(),
            task: None,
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
                this.log = match result {
                    Ok(log) => Read::Ready(Rc::new(log)),
                    Err(e) => Read::Failed(e.message),
                };
                let entries = Rc::new(this.entries().to_vec());
                this.blame.update(cx, |blame, cx| {
                    blame.entries = entries;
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
    pub fn selected(&self) -> Option<&FileHistoryEntry> {
        let wanted = self.picked.as_deref().filter(|id| self.entry(id).is_some());
        initial_entry(self.entries(), wanted.or(self.target.focus.as_deref()))
    }

    fn scroll_to_selected(&self) {
        let at = self
            .selected()
            .and_then(|s| self.entries().iter().position(|e| e.id == s.id));
        if let Some(ix) = at {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
    }

    fn pick(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected().is_none_or(|e| e.id != id) {
            self.picked = Some(id);
            self.show_diff(cx);
            cx.notify();
        }
    }

    fn show_entry(&mut self, id: String, cx: &mut Context<Self>) {
        self.pick(id, cx);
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
            match data.files.iter().find(|f| f.path == path) {
                Some(file) => prepare(file, prefs),
                None if prefs.ignore_whitespace => Ok(Prepared::Note(
                    "没有文本改动（忽略空白开着，只改了空白的不显示）",
                )),
                None => Ok(Prepared::Note("没有文本改动")),
            }
        };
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

    fn row(&self, ix: usize, entry: &FileHistoryEntry, cx: &mut Context<Self>) -> AnyElement {
        let on = self.selected().is_some_and(|e| e.id == entry.id);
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
        let id = entry.id.clone();
        div()
            .id(ix)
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
                    .children(delivered_label(delivered).map(|t| {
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
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                // 两下之间列表重读过的话，第二下落在别的提交上：只当单击
                let again = this.selected().is_some_and(|e| e.id == id);
                if event.click_count() == 2 && again {
                    cx.emit(HistoryEvent::Reveal(id.clone()));
                } else {
                    this.pick(id.clone(), cx);
                }
            }))
            .into_any_element()
    }

    fn list(&self, log: &Rc<Log>, cx: &mut Context<Self>) -> Div {
        let rows = log.clone();
        let list = uniform_list(
            "file-history",
            log.entries.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                range
                    .filter_map(|ix| Some(this.row(ix, rows.entries.get(ix)?, cx)))
                    .collect::<Vec<_>>()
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
            .as_ref()
            .filter(|id| self.entry(id).is_none());
        let missing = missing.map(|id| {
            note(format!(
                "打开时的提交 {} 不在下面：只在合并时改动它的合并提交不会列出来，它改名之前的历史有时也追不到",
                text::short_hash(id)
            ))
        });
        let bar = self.selected().map(|entry| self.entry_bar(entry, cx));
        let diff = div()
            .size_full()
            .flex()
            .flex_col()
            .children(bar)
            .child(div().flex_1().min_h_0().child(self.pane.clone()));
        let list = resizable_panel()
            .size(px(360.))
            .size_range(px(200.)..px(900.))
            .fixed()
            .child(self.list(log, cx));
        let split = h_resizable("file-history-split").with_state(&self.split);
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(missing)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(split.child(list).child(resizable_panel().child(diff))),
            )
            .into_any_element()
    }

    #[cfg(test)]
    pub fn blame_pane(&self) -> Entity<BlamePane> {
        self.blame.clone()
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
