//! 提交图上面的一行：搜提交、回到当前提交。规则在 `jkk_view::graph::search`。

use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::commit_paths;
use jkk_view::graph::owners::WORKDIR_ID;
use jkk_view::graph::search::{self, Entry};

use crate::icons::icon;
use crate::pages::Page;
use crate::{theme, JkkWindow, Load};

/// 一次读几个提交改过的文件
const BATCH: usize = 200;

pub struct Search {
    pub input: Entity<InputState>,
    terms: Vec<String>,
    index: Vec<Entry>,
    /// 命中的行，从上到下
    hits: Vec<usize>,
    /// 提交 → 它改过的文件。提交不会变，读过就不再读
    paths: HashMap<String, Vec<String>>,
    /// 文件没读全的原因
    problem: Option<String>,
    reading: Option<Task<()>>,
}

impl Search {
    pub fn new(window: &mut Window, cx: &mut Context<JkkWindow>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜说明、作者、提交号、文件（Ctrl+F）")
        });
        cx.subscribe(&input, |this, _, event, cx| match event {
            InputEvent::Change => this.search_changed(cx),
            InputEvent::PressEnter { shift, .. } => {
                // 输入法组字时的 Enter 是把字上屏
                if !this.search.input.read(cx).is_composing() {
                    this.search_step(*shift, cx);
                }
            }
            _ => {}
        })
        .detach();
        Search {
            input,
            terms: Vec::new(),
            index: Vec::new(),
            hits: Vec::new(),
            paths: HashMap::new(),
            problem: None,
            reading: None,
        }
    }

    pub fn active(&self) -> bool {
        !self.terms.is_empty()
    }

    /// 在搜、而这一行没有命中：画淡一点。
    pub fn misses(&self, row: usize) -> bool {
        self.active() && self.hits.binary_search(&row).is_err()
    }
}

impl JkkWindow {
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to(Page::Commits, cx);
        self.search.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    /// 按了 Esc：焦点在搜索框里才算，先清空，已经是空的就离开。
    pub fn leave_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let input = self.search.input.read(cx);
        if !input.focus_handle(cx).is_focused(window) || input.is_composing() {
            return false;
        }
        if self.search.active() {
            self.clear_search(window, cx);
        } else {
            window.blur(cx);
        }
        true
    }

    fn selected_row(&self) -> Option<usize> {
        let Load::Loaded(model) = &self.load else {
            return None;
        };
        let id = self.selected.as_ref()?;
        let at = |id: &str| model.commits.iter().position(|c| c.id == id);
        at(id).or_else(|| at(model.delivered(id)?.1))
    }

    fn jump(&mut self, row: Option<usize>, cx: &mut Context<Self>) {
        let Load::Loaded(model) = &self.load else {
            return;
        };
        let Some((row, id)) = row.and_then(|ix| Some((ix, &model.commits.get(ix)?.id))) else {
            return;
        };
        if self.selected.as_ref() == Some(id) {
            // 可能已经滚走了；还看得见时不动
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            return;
        }
        let id = id.clone();
        self.sidebar.update(cx, |sidebar, cx| sidebar.unlight(cx));
        self.reveal(&id, cx);
    }

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        self.search.terms = search::terms(&self.search.input.read(cx).value());
        self.refresh_search();
        if self.search.active() {
            let row = search::step(&self.search.hits, self.selected_row(), false, true);
            self.jump(row, cx);
            self.read_paths(cx);
        }
        cx.notify();
    }

    pub fn search_step(&mut self, back: bool, cx: &mut Context<Self>) {
        let row = search::step(&self.search.hits, self.selected_row(), back, false);
        self.jump(row, cx);
        cx.notify();
    }

    pub fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.search_changed(cx);
    }

    /// 图换了、又读到一批文件：重新找，不挪动选中的提交。
    pub fn refresh_search(&mut self) {
        let Load::Loaded(model) = &self.load else {
            return;
        };
        if self.search.active() {
            let s = &mut self.search;
            s.index = search::index(&model.commits, &model.refs, &model.svn, &s.paths);
            s.hits = search::matches(&s.index, &s.terms);
        } else {
            // 不搜时不占着：几千个提交的文件名有好几兆
            self.search.index = Vec::new();
            self.search.hits = Vec::new();
        }
    }

    /// 一批一批读提交改过的文件，读到多少先搜多少。
    pub fn read_paths(&mut self, cx: &mut Context<Self>) {
        if self.search.reading.is_some() || !self.search.active() {
            return;
        }
        let (Load::Loaded(model), Some(repo)) = (&self.load, self.repo_path()) else {
            return;
        };
        let missing: Vec<String> = model
            .commits
            .iter()
            .chain(model.svn.values().flat_map(|n| &n.delivered))
            .map(|c| c.id.as_str())
            // SVN 节点的 id 不是提交号
            .filter(|id| *id != WORKDIR_ID && !id.starts_with("svn:"))
            .filter(|id| !self.search.paths.contains_key(*id))
            .map(str::to_string)
            .collect();
        if missing.is_empty() {
            return;
        }
        self.search.problem = None;
        self.search.reading = Some(cx.spawn(async move |this, cx| {
            for batch in missing.chunks(BATCH) {
                let (repo, oids) = (repo.clone(), batch.to_vec());
                let work = cx
                    .background_executor()
                    .spawn(async move { commit_paths::read_commit_paths(&repo, &oids) });
                let result = work.await;
                let go_on = this.update(cx, |this, cx| {
                    let ok = result.is_ok();
                    match result {
                        Ok(list) => {
                            let read = list.into_iter().map(|c| (c.oid, c.paths));
                            this.search.paths.extend(read);
                            this.refresh_search();
                        }
                        Err(e) => {
                            let why = e.message.lines().next().unwrap_or_default().to_string();
                            this.search.problem = Some(why);
                        }
                    }
                    cx.notify();
                    // 清空了就不接着读，再搜时从没读过的开始
                    ok && this.search.active()
                });
                if !go_on.unwrap_or(false) {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.search.reading = None;
                cx.notify();
            });
        }));
    }

    pub fn search_bar(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.search;
        let note = s.active().then(|| {
            let at = self.selected_row();
            let at = at.and_then(|row| s.hits.iter().position(|h| *h == row));
            match (s.hits.len(), at) {
                (0, _) if s.reading.is_some() => "正在找…".to_string(),
                (0, _) => "没有找到".to_string(),
                (n, Some(at)) => format!("{} / {n}", at + 1),
                (n, None) => format!("{n} 条"),
            }
        });
        let button = |id: &'static str, name: IconName, tip: &'static str| {
            div()
                .id(id)
                .flex_none()
                .p(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_color(rgb(theme::META))
                .hover(|s| s.bg(rgb(theme::RAISED)).text_color(rgb(theme::FG)))
                .child(icon(name, 14.))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        };
        div()
            .flex_none()
            .h(px(42.))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(
                div().flex_1().min_w(px(120.)).max_w(px(320.)).child(
                    Input::new(&s.input)
                        .small()
                        .text_size(px(12.))
                        .cleanable(true)
                        .prefix(icon(IconName::Search, 13.).text_color(rgb(theme::META))),
                ),
            )
            .children(note.map(|n| div().flex_none().text_color(rgb(theme::META)).child(n)))
            .when(!s.hits.is_empty(), |d| {
                d.child(
                    button("search-up", IconName::ChevronUp, "上一条（Shift+Enter）")
                        .on_click(cx.listener(|this, _, _, cx| this.search_step(true, cx))),
                )
                .child(
                    button(
                        "search-down",
                        IconName::ChevronDown,
                        "下一条（Enter 或 F3）",
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.search_step(false, cx))),
                )
            })
            .children(s.problem.clone().filter(|_| s.active()).map(|why| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(theme::WARN))
                    .child(format!("没能按文件搜：{why}"))
            }))
            .child(
                button("to-head", IconName::LocateFixed, "回到当前提交")
                    .ml_auto()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let Load::Loaded(model) = &this.load else {
                            return;
                        };
                        if let Some(head) = model.head.clone() {
                            this.pick(&head, cx);
                            this.reveal(&head, cx);
                        }
                    })),
            )
    }
}
