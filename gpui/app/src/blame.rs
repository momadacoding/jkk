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
use jiff::{tz::TimeZone, Timestamp};
use jkk_core::engine::file_history::{blame_file, BlameData, BlameLine, FileHistoryEntry};
use jkk_core::engine::svn_file_history::{
    svn_blame_overlay, OverlayResult, OverlayTarget, SvnFetchError,
};
use jkk_core::engine::svn_xml::BlameRevAuthor;
use jkk_view::history::{
    block_starts, delivered_label, describe, heat, is_uncommitted, previous, BlameRev,
};

use jkk_view::svn::file_log::{apply_overlay, overlay_targets, Overlay, Source};

use crate::detail::note;
use crate::file_history::{button, day, svn_error};
use crate::{text, theme};

const LINE_HEIGHT: f32 = 18.;
const WHO_WIDTH: f32 = 250.;
const NUMBER_WIDTH: f32 = 52.;

pub enum BlameEvent {
    /// 点了一段：看这个提交的改动
    Commit(String),
    Reveal(String),
    /// 点了一段从 SVN 来的。`baseline`：这些行在 git 里归的基线
    Revision {
        rev: u64,
        baseline: String,
    },
    RevealRevision {
        rev: u64,
        baseline: String,
    },
}

struct Blamed {
    data: Rc<BlameData>,
    /// 基线带进来的行真正的出处。还没查到、没有基线的行时为 None
    svn: Option<Overlay>,
    /// 与行一一对应：是不是一段的开头
    starts: Vec<bool>,
    /// 与行一一对应：有多新
    heat: Vec<f32>,
    /// 制表符换成空格后的每一行，画的是它
    shown: Rc<Vec<SharedString>>,
    /// 最宽的一行占几个半角字宽
    columns: usize,
}

impl Blamed {
    fn new(
        data: Rc<BlameData>,
        svn: Option<Overlay>,
        shown: Rc<Vec<SharedString>>,
        columns: usize,
    ) -> Self {
        let who = |ix: usize| source(svn.as_ref(), ix);
        let origins = data.lines.iter().enumerate().map(|(ix, l)| match who(ix) {
            Some(who) => (who.rev, ""),
            None => (0, l.commit.as_str()),
        });
        let starts = block_starts(origins);
        let time = |(ix, l): (usize, &BlameLine)| {
            if is_uncommitted(&l.commit) {
                return None;
            }
            // 按 SVN 提交的时间算：一条基线能带进来好几年的改动，不能都算它那一天的
            let svn = who(ix).and_then(|w| w.date.parse::<Timestamp>().ok());
            let git = || data.commits.get(&l.commit).map_or(0, |c| c.time);
            Some(svn.map_or_else(git, |t| t.as_second()))
        };
        let times: Vec<_> = data.lines.iter().enumerate().map(time).collect();
        Blamed {
            starts,
            heat: heat(&times),
            data,
            svn,
            shown,
            columns,
        }
    }
}

fn source(svn: Option<&Overlay>, ix: usize) -> Option<&BlameRevAuthor> {
    match svn?.lines.get(ix)? {
        Source::Svn(who) => Some(who),
        _ => None,
    }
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
    /// 已经加载的 SVN 提交说明，提示里用
    pub messages: Rc<HashMap<u64, String>>,
    /// 还没切到这一页时不读：大文件的 Blame 要好几秒
    wanted: bool,
    read: Read,
    scroll: UniformListScrollHandle,
    /// 代码那一栏的左右滚动
    side: ScrollHandle,
    /// 上一次查 SVN 出处查了哪些、查到什么
    looked_up: Option<(Vec<OverlayTarget>, Vec<OverlayResult>)>,
    task: Option<Task<()>>,
    /// 正在查哪些的 SVN 出处
    svn_task: Option<(Vec<OverlayTarget>, Task<()>)>,
    #[cfg(test)]
    pub lookups: usize,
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
            messages: Rc::default(),
            wanted: false,
            read: Read::Loading,
            scroll: UniformListScrollHandle::new(),
            side: ScrollHandle::new(),
            looked_up: None,
            task: None,
            svn_task: None,
            #[cfg(test)]
            lookups: 0,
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

    /// 每行左边该写谁，给测试看。
    #[cfg(test)]
    pub fn who(&self) -> Vec<String> {
        let Read::Ready(b) = &self.read else {
            return Vec::new();
        };
        let who = |(ix, l): (usize, &BlameLine)| match source(b.svn.as_ref(), ix) {
            Some(who) => format!("r{}", who.rev),
            None => l.commit.clone(),
        };
        b.data.lines.iter().enumerate().map(who).collect()
    }

    #[cfg(test)]
    pub fn notes(&self) -> Vec<String> {
        self.svn_notes()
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
        self.svn_task = None;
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
            let columns = shown.iter().map(|l| columns(l)).max().unwrap_or(0);
            let shown: Vec<SharedString> = shown.into_iter().map(Into::into).collect();
            Ok::<_, String>((data, shown, columns))
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((data, shown, columns)) => {
                        this.took(Rc::new(data), Rc::new(shown), columns, cx);
                    }
                    Err(e) => {
                        this.read = Read::Failed(e);
                        this.svn_task = None;
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn took(
        &mut self,
        data: Rc<BlameData>,
        shown: Rc<Vec<SharedString>>,
        columns: usize,
        cx: &mut Context<Self>,
    ) {
        let targets = overlay_targets(&data);
        // 看着工作区时每存一次都会重读，基线那些行的出处不会变：直接套上，不闪回基线
        let known = self
            .looked_up
            .as_ref()
            .filter(|(asked, _)| *asked == targets);
        let svn = known.map(|(_, found)| apply_overlay(&data, &targets, found));
        let done = targets.is_empty() || svn.as_ref().is_some_and(|svn| svn.failure.is_none());
        let svn = svn.filter(|_| !targets.is_empty());
        self.read = Read::Ready(Rc::new(Blamed::new(data, svn, shown, columns)));
        if done {
            self.svn_task = None;
        } else if self.svn_task.as_ref().is_none_or(|(t, _)| *t != targets) {
            // 问的一样就等着，查回来会套到最新的行上：丢掉任务并不会停下已经在跑的 svn
            self.look_up(targets, cx);
        }
    }

    /// 基线带进来的行，去 SVN 查真正的提交和作者。长历史的文件要几十秒，先按基线显示着。
    fn look_up(&mut self, targets: Vec<OverlayTarget>, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.lookups += 1;
        }
        let (repo, asked) = (self.repo.clone(), targets.clone());
        let asking = targets.clone();
        let work = cx
            .background_executor()
            .spawn(async move { svn_blame_overlay(&repo, &asked) });
        let task = cx.spawn(async move |this, cx| {
            let found = work.await.unwrap_or_else(|e| {
                let error = SvnFetchError::from(e);
                let failed = |_: &OverlayTarget| OverlayResult::Failed {
                    error: error.clone(),
                };
                targets.iter().map(failed).collect()
            });
            let _ = this.update(cx, |this, cx| {
                this.svn_task = None;
                if let Read::Ready(b) = &this.read {
                    let svn = apply_overlay(&b.data, &targets, &found);
                    let (data, shown) = (b.data.clone(), b.shown.clone());
                    let b = Blamed::new(data, Some(svn), shown, b.columns);
                    this.read = Read::Ready(Rc::new(b));
                }
                this.looked_up = Some((targets, found));
                cx.notify();
            });
        });
        self.svn_task = Some((asking, task));
    }

    /// SVN 出处没查全时说明白。
    fn svn_notes(&self) -> Vec<String> {
        let Read::Ready(b) = &self.read else {
            return Vec::new();
        };
        if self.svn_task.is_some() {
            return vec!["正在查 SVN 出处，基线带进来的行先写基线…".to_string()];
        }
        let Some(svn) = &b.svn else { return Vec::new() };
        let failed = svn.failure.as_ref().map(|e| {
            let why = svn_error(e);
            format!("没查到 SVN 出处：{why}这些行仍写基线。")
        });
        let unmapped =
            (svn.unmapped > 0).then(|| format!("有 {} 行没对上 SVN 版本，仍写基线", svn.unmapped));
        failed.into_iter().chain(unmapped).collect()
    }

    fn row(&self, b: &Rc<Blamed>, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let line = b.data.lines.get(ix)?;
        let start = *b.starts.get(ix)?;
        let info = b.data.commits.get(&line.commit);
        let pending = is_uncommitted(&line.commit);
        let svn = source(b.svn.as_ref(), ix);
        let time = match svn {
            Some(who) => Some(text::svn_time_text(&who.date, &self.tz)),
            None => info.map(|i| text::time_text(i.time, &self.tz)),
        };
        let author = match svn {
            Some(who) => Some(text::svn_author(&who.author)),
            None => info.map(|i| i.author.clone()),
        };
        let name = match svn {
            Some(who) => format!("r{}", who.rev),
            None => text::short_hash(&line.commit),
        };
        let tip: SharedString = match (pending, info, &time) {
            (_, _, Some(time)) if svn.is_some() => {
                let message = svn.and_then(|who| self.messages.get(&who.rev));
                let message = message.map_or("（说明还没加载）", |m| m.trim());
                let who = author.as_deref().unwrap_or_default();
                let base = text::short_hash(&line.commit);
                format!("{name} {message}\n{who} · {time}\n随基线 {base} 进来").into()
            }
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
        let heat = b.heat.get(ix).copied().unwrap_or(0.);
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
                        .child(name),
                )
                .children(author.map(|author| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(theme::MID))
                        .child(author)
                }))
                .children(time.map(|t| label(theme::META).child(day(&t))))
            })
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when(!pending, |d| {
                let (id, rev) = (line.commit.clone(), svn.map(|who| who.rev));
                d.cursor_pointer()
                    .hover(|s| s.bg(rgba(theme::HOVER_BG)))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let id = id.clone();
                        cx.emit(match rev {
                            Some(rev) => BlameEvent::Revision { rev, baseline: id },
                            None => BlameEvent::Commit(id),
                        });
                    }))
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
            if let Some(who) = source(b.svn.as_ref(), ix) {
                let rev = who.rev;
                let send = |event: fn(u64, String) -> BlameEvent| {
                    let (this, id) = (this.clone(), id.clone());
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |_, cx| cx.emit(event(rev, id.clone())));
                    }
                };
                let see = |rev, baseline| BlameEvent::Revision { rev, baseline };
                let reveal = |rev, baseline| BlameEvent::RevealRevision { rev, baseline };
                let line = copy("这一行", line.content.clone());
                return menu
                    .item(PopupMenuItem::new("查看这个提交里的改动").on_click(send(see)))
                    .item(PopupMenuItem::new("在提交图中定位").on_click(send(reveal)))
                    .separator()
                    .item(
                        PopupMenuItem::new("复制版本号")
                            .on_click(copy("版本号", format!("r{rev}"))),
                    )
                    .item(PopupMenuItem::new("复制这一行").on_click(line));
            }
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
        let notes = self.svn_notes().into_iter().map(note);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.header(cx))
            .children(notes)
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
