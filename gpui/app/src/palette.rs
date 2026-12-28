//! 命令窗口（Ctrl+P）的样子和按键。条目与排序在 `jkk_view::shell::palette`。

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::tree::{self, TreeListing};
use jkk_view::history::Tab;
use jkk_view::shell::palette::{rank, rank_files, Act, Entry, Match};

use crate::theme;

pub enum PaletteEvent {
    Run { id: String, act: Act },
    Close,
}

pub struct Palette {
    pub input: Entity<InputState>,
    entries: Vec<Entry>,
    recent: Vec<String>,
    /// 第二步筛出来的文件
    found: Vec<Entry>,
    /// 显示哪几条：在 `entries` 或 `found` 里的下标
    shown: Vec<(usize, Match)>,
    pub at: usize,
    scroll: ScrollHandle,
    repo: Option<String>,
    /// 在选文件；None 是第一步
    files: Option<Files>,
    /// 关掉时焦点还给它
    pub before: Option<FocusHandle>,
}

/// 第二步：从 HEAD 的文件里挑一个。
struct Files {
    tab: Tab,
    list: Listing,
    /// 第一步时输入了什么，按 Esc 退回去还要用
    before: SharedString,
    /// 筛出来之前就按了 Enter：筛完再执行，不能执行上一次的结果
    enter: bool,
    task: Option<Task<()>>,
}

enum Listing {
    Loading,
    Failed(String),
    Ready(Arc<TreeListing>),
}

const HINT: &str = "搜仓库、分支、工作区、命令";

impl EventEmitter<PaletteEvent> for Palette {}

impl Palette {
    pub fn new(
        entries: Vec<Entry>,
        recent: Vec<String>,
        repo: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let before = window.focused(cx);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(HINT));
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::Change => this.search(cx),
            // 输入法组字时的 Enter 是把字上屏
            InputEvent::PressEnter { .. } if !this.input.read(cx).is_composing() => {
                this.run(this.at, window, cx);
            }
            _ => {}
        })
        .detach();
        let mut this = Palette {
            input,
            entries,
            recent,
            found: Vec::new(),
            shown: Vec::new(),
            at: 0,
            scroll: ScrollHandle::new(),
            repo,
            files: None,
            before,
        };
        this.search(cx);
        this
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        if self.files.is_some() {
            return self.search_files(cx);
        }
        let query = self.input.read(cx).value();
        self.shown = rank(&self.entries, &query, &self.recent);
        self.back_to_top(cx);
    }

    fn back_to_top(&mut self, cx: &mut Context<Self>) {
        self.at = 0;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn run(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(files) = self.files.as_mut().filter(|f| f.task.is_some()) {
            files.enter = true;
            return;
        }
        let entry = self.shown.get(at).and_then(|(ix, _)| self.entry(*ix));
        // 灰着的不执行，窗口也留着：原因就写在那一行上
        let Some(e) = entry.filter(|e| e.blocked.is_none()) else {
            return;
        };
        let (id, act) = (e.id.clone(), e.act.clone());
        match act {
            Act::PickFile(tab) => self.pick_file(tab, window, cx),
            act => cx.emit(PaletteEvent::Run { id, act }),
        }
    }

    fn entry(&self, ix: usize) -> Option<&Entry> {
        match self.files {
            Some(_) => self.found.get(ix),
            None => self.entries.get(ix),
        }
    }

    /// 换到第二步：列出 HEAD 里的文件。
    fn pick_file(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let before = self.input.read(cx).value();
        let work = cx
            .background_executor()
            .spawn(async move { tree::list_tree_with_limit(&repo, "HEAD", tree::MAX_HEAD_FILES) });
        let task = cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let Some(files) = &mut this.files else { return };
                files.task = None;
                files.list = match result {
                    Ok(list) => Listing::Ready(Arc::new(list)),
                    Err(e) => Listing::Failed(e.message),
                };
                this.search(cx);
            });
        });
        self.files = Some(Files {
            tab,
            list: Listing::Loading,
            before,
            enter: false,
            task: Some(task),
        });
        self.found.clear();
        self.shown.clear();
        let hint = match tab {
            Tab::History => "看哪个文件的历史",
            Tab::Blame => "Blame 哪个文件",
        };
        self.refill("", hint, window, cx);
    }

    fn refill(
        &mut self,
        text: impl Into<SharedString>,
        hint: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.into();
        self.input.update(cx, |input, cx| {
            input.set_placeholder(hint, window, cx);
            input.set_value(text, window, cx);
        });
        self.back_to_top(cx);
    }

    /// 仓库可能有十几万个文件，放到后台筛，打字不卡。
    fn search_files(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value();
        let Some(files) = &mut self.files else { return };
        let Listing::Ready(list) = &files.list else {
            return cx.notify();
        };
        let (list, tab) = (list.clone(), files.tab);
        let work = cx
            .background_executor()
            .spawn(async move { rank_files(&list.paths, &query, tab) });
        files.task = Some(cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                let Some(files) = &mut this.files else { return };
                files.task = None;
                let enter = std::mem::take(&mut files.enter);
                let hits = found.iter().enumerate();
                this.shown = hits.map(|(ix, (_, hit))| (ix, hit.clone())).collect();
                this.found = found.into_iter().map(|(e, _)| e).collect();
                this.back_to_top(cx);
                if let Some(e) = this.found.first().filter(|_| enter) {
                    let (id, act) = (e.id.clone(), e.act.clone());
                    cx.emit(PaletteEvent::Run { id, act });
                }
            });
        }));
        cx.notify();
    }

    /// 输入框不管的几个键。返回有没有用上。
    pub fn key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.input.read(cx).is_composing() {
            return false;
        }
        match key {
            "down" => self.at = (self.at + 1).min(self.shown.len().saturating_sub(1)),
            "up" => self.at = self.at.saturating_sub(1),
            "escape" => {
                // 在选文件时先退回上一步
                if let Some(files) = self.files.take() {
                    self.refill(files.before, HINT, window, cx);
                    self.search(cx);
                    return true;
                }
                cx.emit(PaletteEvent::Close);
                return true;
            }
            // 焦点只待在输入框里：放它走，就会落到后面那层的按钮上
            "tab" => return true,
            _ => return false,
        }
        self.scroll.scroll_to_item(self.at);
        cx.notify();
        true
    }

    fn row(&self, at: usize, entry: &Entry, hit: &Match, cx: &mut Context<Self>) -> AnyElement {
        let on = at == self.at;
        let off = entry.blocked.is_some();
        let mark = HighlightStyle {
            color: Some(rgb(theme::ACCENT).into()),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let marks = letters(&entry.label, &hit.positions).map(|r| (r, mark));
        let label = StyledText::new(entry.label.clone()).with_highlights(marks.collect::<Vec<_>>());
        let end = entry.blocked.map_or(entry.detail.clone(), str::to_string);
        div()
            .id(SharedString::from(entry.id.clone()))
            .flex_none()
            .h(px(34.))
            .px(px(12.))
            .mx(px(6.))
            .flex()
            .items_center()
            .gap(px(12.))
            .rounded(px(7.))
            .when(on, |d| d.bg(rgba(theme::SELECTED_BG)))
            .when(!off, |d| d.cursor_pointer())
            .text_color(rgb(if off { theme::META } else { theme::FG }))
            .child(
                div()
                    .flex_none()
                    .w(px(44.))
                    .text_size(px(11.))
                    .text_color(rgb(if on { theme::MID } else { theme::META }))
                    .child(entry.group.label()),
            )
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(
                div()
                    .flex_none()
                    .max_w(px(220.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(rgb(match (off, on) {
                        (true, _) => theme::WARN,
                        (_, true) => theme::MID,
                        _ => theme::META,
                    }))
                    .child(end),
            )
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.at != at {
                    this.at = at;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.run(at, window, cx)))
            .into_any_element()
    }
}

/// 第几个字符换成第几个字节，连着的并成一段。
fn letters(text: &str, positions: &[usize]) -> impl Iterator<Item = Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (n, (at, c)) in text.char_indices().enumerate() {
        if positions.binary_search(&n).is_err() {
            continue;
        }
        let end = at + c.len_utf8();
        match out.last_mut() {
            Some(last) if last.end == at => last.end = end,
            _ => out.push(at..end),
        }
    }
    out.into_iter()
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = self
            .shown
            .iter()
            .enumerate()
            .filter_map(|(at, (ix, hit))| Some(self.row(at, self.entry(*ix)?, hit, cx)))
            .collect();
        let empty = rows.is_empty();
        let nothing = match self.files.as_ref().map(|f| &f.list) {
            Some(Listing::Loading) => "正在列出文件…".to_string(),
            Some(Listing::Failed(e)) => format!("列不出文件：{e}"),
            _ => "没有匹配的".to_string(),
        };
        let cut = match self.files.as_ref().map(|f| &f.list) {
            Some(Listing::Ready(l)) if l.truncated => {
                Some(format!("文件太多，只在前 {} 个里找", l.paths.len()))
            }
            _ => None,
        };
        let esc = if self.files.is_some() {
            "返回"
        } else {
            "关闭"
        };
        let hint = |key: &'static str, what: &'static str| {
            let key = div()
                .px(px(5.))
                .rounded(px(4.))
                .bg(rgb(theme::BG))
                .child(key);
            div().flex().gap(px(6.)).child(key).child(what)
        };
        div()
            .id("palette-back")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(70.))
            .bg(rgba(theme::SHADE_BG))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(PaletteEvent::Close)))
            .child(
                div()
                    .id("palette")
                    // 点在框里不算点背景
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .w(px(620.))
                    .max_h(relative(0.7))
                    .flex()
                    .flex_col()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(theme::BORDER))
                    .bg(rgb(theme::RAISED))
                    .shadow_lg()
                    .child(
                        div()
                            .flex_none()
                            .p(px(10.))
                            .child(Input::new(&self.input).appearance(false).text_size(px(15.))),
                    )
                    .child(div().flex_none().h(px(1.)).bg(rgb(theme::BORDER)))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .min_h_0()
                            .child(
                                div()
                                    .id("palette-list")
                                    .min_h_0()
                                    .py(px(6.))
                                    .flex()
                                    .flex_col()
                                    .track_scroll(&self.scroll)
                                    .overflow_y_scroll()
                                    .children(rows)
                                    .when(empty, |d| {
                                        d.child(
                                            div()
                                                .p(px(14.))
                                                .text_color(rgb(theme::META))
                                                .child(nothing),
                                        )
                                    }),
                            )
                            .vertical_scrollbar(&self.scroll),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .gap(px(16.))
                            .px(px(18.))
                            .py(px(9.))
                            .border_t_1()
                            .border_color(rgb(theme::BORDER))
                            .text_size(px(11.))
                            .text_color(rgb(theme::META))
                            .child(hint("↑ ↓", "选择"))
                            .child(hint("Enter", "执行"))
                            .child(hint("Esc", esc))
                            .children(cut.map(|t| div().ml_auto().child(t))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::letters;

    #[test]
    fn marked_letters_become_byte_ranges() {
        let ranges = |text, at: &[usize]| letters(text, at).collect::<Vec<_>>();
        assert_eq!(ranges("提交图 a", &[0, 1, 4]), [0..6, 10..11]);
        assert!(ranges("abc", &[]).is_empty());
    }
}
