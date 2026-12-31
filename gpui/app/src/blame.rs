//! Blame：左边一栏写每段是哪个提交、谁、什么时候改的，右边是代码。
//!
//! 代码太宽时只有代码那一栏左右滚，左边的栏一直看得到：长行滚过去之后还要知道是谁改的。

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use jkk_core::engine::file_history::{blame_file, BlameData, FileHistoryEntry};
use jkk_view::history::{
    block_starts, delivered_label, describe, heat, is_uncommitted, previous, BlameRev,
};

use crate::detail::note;
use crate::file_history::{button, day};
use crate::{text, theme};

const LINE_HEIGHT: f32 = 18.;
const WHO_WIDTH: f32 = 250.;
const NUMBER_WIDTH: f32 = 52.;

pub enum BlameEvent {
    /// 点了一段：看这个提交的改动
    Commit(String),
    Reveal(String),
}

struct Blamed {
    data: BlameData,
    /// 与行一一对应：是不是一段的开头
    starts: Vec<bool>,
    heat: HashMap<String, f32>,
    /// 制表符换成空格后的每一行，画的是它
    shown: Vec<SharedString>,
    /// 最宽的一行占几个半角字宽
    columns: usize,
}

enum Read {
    Loading,
    Failed(String),
    Ready(Rc<Blamed>),
}

pub struct BlamePane {
    repo: String,
    /// 打开时看的那一版，翻到别的版本后给个回去的按钮
    initial: BlameRev,
    rev: BlameRev,
    tz: TimeZone,
    pub entries: Rc<Vec<FileHistoryEntry>>,
    /// 还没切到这一页时不读：大文件的 Blame 要好几秒
    wanted: bool,
    read: Read,
    scroll: UniformListScrollHandle,
    /// 代码那一栏的左右滚动
    side: ScrollHandle,
    task: Option<Task<()>>,
}

impl EventEmitter<BlameEvent> for BlamePane {}

impl BlamePane {
    pub fn new(repo: String, rev: BlameRev, tz: TimeZone, _: &mut Context<Self>) -> Self {
        BlamePane {
            repo,
            initial: rev.clone(),
            rev,
            tz,
            entries: Rc::default(),
            wanted: false,
            read: Read::Loading,
            scroll: UniformListScrollHandle::new(),
            side: ScrollHandle::new(),
            task: None,
        }
    }

    #[cfg(test)]
    pub fn rev(&self) -> &BlameRev {
        &self.rev
    }

    /// 每行归到哪个提交，给测试看。
    #[cfg(test)]
    pub fn commits(&self) -> Vec<String> {
        match &self.read {
            Read::Ready(b) => b.data.lines.iter().map(|l| l.commit.clone()).collect(),
            _ => Vec::new(),
        }
    }

    pub fn show(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.wanted, true) {
            self.load(cx);
        }
    }

    pub fn look_at(&mut self, rev: BlameRev, cx: &mut Context<Self>) {
        self.wanted = true;
        if self.rev == rev && !matches!(self.read, Read::Failed(_)) && self.task.is_some() {
            return;
        }
        self.rev = rev;
        // 不能把别的版本当成这一版显示
        self.read = Read::Loading;
        self.scroll = UniformListScrollHandle::new();
        self.side = ScrollHandle::new();
        self.load(cx);
    }

    /// 固定的版本不会变，只有工作区那一版和 HEAD 要重读。读完之前留着旧的，免得编辑器每存一次都闪。
    pub fn changed(&mut self, head: bool, cx: &mut Context<Self>) {
        let moves = match self.rev.rev.as_deref() {
            None => true,
            Some(rev) => head && rev == "HEAD",
        };
        if self.wanted && moves {
            self.load(cx);
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let (repo, rev) = (self.repo.clone(), self.rev.clone());
        let work = cx.background_executor().spawn(async move {
            let data = blame_file(&repo, &rev.path, rev.rev.as_deref()).map_err(|e| e.message)?;
            let shown: Vec<_> = data.lines.iter().map(|l| expand_tabs(&l.content)).collect();
            Ok::<_, String>(Blamed {
                starts: block_starts(&data.lines),
                heat: heat(&data.commits),
                columns: shown.iter().map(|l| columns(l)).max().unwrap_or(0),
                shown: shown.into_iter().map(Into::into).collect(),
                data,
            })
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.read = match result {
                    Ok(b) => Read::Ready(Rc::new(b)),
                    Err(e) => Read::Failed(e),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn row(&self, b: &Rc<Blamed>, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let line = b.data.lines.get(ix)?;
        let start = *b.starts.get(ix)?;
        let info = b.data.commits.get(&line.commit);
        let pending = is_uncommitted(&line.commit);
        let time = info.map(|i| text::time_text(i.time, &self.tz));
        let tip: SharedString = match (pending, info, &time) {
            (true, ..) => "还没提交的改动".into(),
            (_, Some(i), Some(time)) => {
                let hash = text::short_hash(&line.commit);
                let mut tip = format!("{hash} {}\n{} · {time}", i.summary, i.author);
                if let Some(t) = delivered_label(i.delivered.as_ref()) {
                    tip = format!("{tip}\n{t}");
                }
                tip.into()
            }
            _ => line.commit.clone().into(),
        };
        let heat = b.heat.get(&line.commit).copied().unwrap_or(0.);
        let label = |color| div().flex_none().text_color(rgb(color));
        let who = div()
            .id(("who", ix))
            .flex_none()
            .w(px(WHO_WIDTH))
            .h_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .pr(px(10.))
            .text_size(px(11.))
            .child(
                div()
                    .flex_none()
                    .w(px(3.))
                    .h_full()
                    .bg(rgb(theme::WARN))
                    .opacity(0.1 + 0.9 * heat),
            )
            .when(start && pending, |d| {
                d.child(label(theme::WARN).child("未提交"))
            })
            .when(start && !pending, |d| {
                d.child(
                    label(theme::ACCENT)
                        .w(px(54.))
                        .font_family(theme::MONO_FONT)
                        .child(text::short_hash(&line.commit)),
                )
                .children(info.map(|i| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(theme::MID))
                        .child(i.author.clone())
                }))
                .children(time.map(|t| label(theme::META).child(day(&t))))
            })
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when(!pending, |d| {
                let id = line.commit.clone();
                d.cursor_pointer()
                    .hover(|s| s.bg(rgba(theme::HOVER_BG)))
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(BlameEvent::Commit(id.clone()))),
                    )
            });
        let code = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .relative()
            .child(
                div()
                    .absolute()
                    .left(self.side.offset().x + px(10.))
                    .whitespace_nowrap()
                    .child(b.shown.get(ix)?.clone()),
            );
        Some(
            div()
                .id(ix)
                .h(px(LINE_HEIGHT))
                .w_full()
                .flex()
                .line_height(px(LINE_HEIGHT))
                // 一段一条细线，看得出改动的边界
                .relative()
                .when(start && ix > 0, |d| {
                    let line = div().absolute().top_0().left_0().w_full().h(px(1.));
                    d.child(line.bg(rgb(theme::RAISED)))
                })
                .on_scroll(cx.listener(|this, event, _, cx| this.sideways(event, cx)))
                .child(who)
                .child(
                    div()
                        .flex_none()
                        .w(px(NUMBER_WIDTH))
                        .pr(px(10.))
                        .text_right()
                        .font_family(theme::MONO_FONT)
                        .text_color(rgb(theme::META))
                        .child(line.final_line.to_string()),
                )
                .child(code.font_family(theme::MONO_FONT))
                .context_menu(self.menu(b.clone(), ix, cx))
                .into_any_element(),
        )
    }

    /// 左右滚，或按着 Shift 滚。挂在行上而不是列表外面：要赶在列表之前接住，不然会连着上下也滚。
    fn sideways(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(LINE_HEIGHT));
        let x = if event.modifiers.shift && delta.x.is_zero() {
            delta.y
        } else {
            delta.x
        };
        // 触控板上下滚时多少带一点左右，不算
        if x.is_zero() || (!event.modifiers.shift && x.abs() < delta.y.abs()) {
            return;
        }
        cx.stop_propagation();
        let mut at = self.side.offset();
        at.x = (at.x + x).clamp(-self.side.max_offset().x, px(0.));
        self.side.set_offset(at);
        cx.notify();
    }

    fn menu(
        &self,
        b: Rc<Blamed>,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.weak_entity();
        let entries = self.entries.clone();
        move |menu, _, _| {
            let Some(line) = b.data.lines.get(ix) else {
                return menu;
            };
            let id = line.commit.clone();
            let pending = is_uncommitted(&id);
            let listed = entries.iter().any(|e| e.id == id);
            let before = previous(b.data.commits.get(&id));
            let send = |event: fn(String) -> BlameEvent| {
                let (this, id) = (this.clone(), id.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |_, cx| cx.emit(event(id.clone())));
                }
            };
            let copy = |what: &'static str, text: String| {
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    crate::copied::copy(what, text.clone(), cx);
                }
            };
            let this = this.clone();
            menu.item(
                PopupMenuItem::new("查看这个提交里的改动")
                    .disabled(!listed)
                    .on_click(send(BlameEvent::Commit)),
            )
            .item(
                PopupMenuItem::new("在提交图中定位")
                    .disabled(pending)
                    .on_click(send(BlameEvent::Reveal)),
            )
            .item(
                PopupMenuItem::new("Blame 这次改动之前的版本")
                    .disabled(before.is_none())
                    .on_click(move |_, _, cx| {
                        let Some(rev) = before.clone() else { return };
                        let _ = this.update(cx, |this, cx| this.look_at(rev, cx));
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("复制提交号")
                    .disabled(pending)
                    .on_click(copy("提交号", id.clone())),
            )
            .item(PopupMenuItem::new("复制这一行").on_click(copy("这一行", line.content.clone())))
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let mut title = format!("Blame：{}", describe(&self.rev, &self.entries));
        if self.rev.path != self.initial.path {
            title = format!("{title}（当时的路径 {}）", self.rev.path);
        }
        let lines = match &self.read {
            Read::Ready(b) if !b.data.binary && b.data.truncated => Some(format!(
                "{} 行，只显示前 {} 行",
                b.data.total_lines,
                b.data.lines.len()
            )),
            Read::Ready(b) if !b.data.binary => Some(format!("{} 行", b.data.total_lines)),
            _ => None,
        };
        let initial = self.initial.clone();
        let back = (self.rev != initial).then(|| {
            let label = format!("回到 {}", describe(&initial, &self.entries));
            button("blame-back", label)
                .max_w(px(320.))
                .bg(rgb(theme::RAISED))
                .on_click(cx.listener(move |this, _, _, cx| this.look_at(initial.clone(), cx)))
                .test_support()
        });
        div()
            .flex_none()
            .h(px(34.))
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(div().flex_1().min_w_0().truncate().child(title))
            .children(lines.map(|t| div().flex_none().text_color(rgb(theme::META)).child(t)))
            .children(back)
    }

    fn body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let b = match &self.read {
            Read::Loading => return note("正在 Blame…"),
            Read::Failed(e) => return note(format!("Blame 失败：{e}")),
            Read::Ready(b) if b.data.binary => return note("二进制文件，没法按行 Blame"),
            Read::Ready(b) if b.data.lines.is_empty() => return note("空文件"),
            Read::Ready(b) => b.clone(),
        };
        let font = window.text_system().resolve_font(&font(theme::MONO_FONT));
        let advance = window.text_system().advance(font, px(12.), 'm');
        let advance = advance.map_or(px(7.5), |size| size.width);
        let width = advance * b.columns as f32 + px(30.);
        let rows = b.clone();
        let list = uniform_list(
            "blame-lines",
            b.data.lines.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                range
                    .filter_map(|ix| this.row(&rows, ix, cx))
                    .collect::<Vec<_>>()
            }),
        );
        // 代码那一栏多宽、滚到哪，由底下这一条管；行按它的位置挪
        let ruler = div()
            .relative()
            .flex_none()
            .ml(px(WHO_WIDTH + NUMBER_WIDTH))
            .h(px(14.))
            .child(
                div()
                    .id("blame-side")
                    .size_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.side)
                    .child(div().flex_none().w(width).h(px(1.))),
            )
            .horizontal_scrollbar(&self.side);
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
            .child(ruler)
            .into_any_element()
    }
}

/// 制表符按 4 格对齐换成空格：控件不会按制表位排。
fn expand_tabs(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut at = 0;
    for c in line.trim_end_matches('\r').chars() {
        if c == '\t' {
            let n = 4 - at % 4;
            out.extend(std::iter::repeat_n(' ', n));
            at += n;
        } else {
            out.push(c);
            at += 1 + usize::from(!c.is_ascii());
        }
    }
    out
}

/// 占几个半角字宽。汉字算两个，别的非英文字符也按两个算：宁可多留一点，不能滚不到头。
fn columns(line: &str) -> usize {
    line.chars().map(|c| 1 + usize::from(!c.is_ascii())).sum()
}

impl Render for BlamePane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = self.body(window, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.header(cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::{columns, expand_tabs};

    #[test]
    fn tabs_reach_the_next_stop() {
        assert_eq!(expand_tabs("\ta\tb\r"), "    a   b");
        assert_eq!(expand_tabs("中\tx"), "中  x");
        assert_eq!(columns("a中"), 3);
    }
}
