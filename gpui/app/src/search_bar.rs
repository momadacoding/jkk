//! 提交图上面的一行：搜提交、回到当前提交。规则在 `jkk_view::graph::search`。

use std::collections::{HashMap, HashSet};

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::commit_paths;
use jkk_core::engine::svn_log_paths::{fetch_log_paths, read_log_paths, RevPaths, FETCH_CHUNK};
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
    /// SVN revision → 它改过的文件，不归 git 管的也在内
    rev_paths: HashMap<u64, Vec<String>>,
    /// 这次搜索里问过的 revision。没问到的不反复问
    asked: HashSet<u64>,
    /// 还要从服务器问几个 revision
    fetching: usize,
    /// 文件没读全的原因
    problem: Option<String>,
    /// SVN 那边没读全的原因。有它就不再联网，重新开始搜才再试
    svn_problem: Option<String>,
    reading: Option<Task<()>>,
    /// 问 revision 改了哪些文件。与上面分开：服务器没响应时，本地的提交照样能按文件搜
    asking: Option<Task<()>>,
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
            rev_paths: HashMap::new(),
            asked: HashSet::new(),
            fetching: 0,
            problem: None,
            svn_problem: None,
            reading: None,
            asking: None,
        }
    }

    /// 换了仓库。revision 号只在一个仓库里有意义，正在读的也不能写进来。
    pub fn forget_repo(&mut self) {
        self.rev_paths.clear();
        self.start_over();
        self.reading = None;
        self.asking = None;
        self.fetching = 0;
    }

    fn start_over(&mut self) {
        self.asked.clear();
        self.svn_problem = None;
    }

    fn take_revs(&mut self, list: Vec<RevPaths>) {
        let read = list.into_iter().map(|r| (r.rev, r.paths));
        self.rev_paths.extend(read);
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
        let again = !self.search.active();
        self.search.terms = search::terms(&self.search.input.read(cx).value());
        if again && self.search.asking.is_none() {
            self.search.start_over();
        }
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
            s.index = search::index(
                &model.commits,
                &model.refs,
                &model.svn,
                &s.paths,
                &s.rev_paths,
            );
            s.hits = search::matches(&s.index, &s.terms);
        } else {
            // 不搜时不占着：几千个提交的文件名有好几兆
            self.search.index = Vec::new();
            self.search.hits = Vec::new();
        }
    }

    /// 图上还不知道改了哪些文件的 revision，新的在前。
    fn unknown_revs(&self) -> Vec<u64> {
        let Load::Loaded(model) = &self.load else {
            return Vec::new();
        };
        let s = &self.search;
        if s.svn_problem.is_some() {
            return Vec::new();
        }
        let revs = model.commits.iter().filter_map(|c| model.svn.get(&c.id));
        revs.map(|n| n.rev)
            .filter(|r| !s.rev_paths.contains_key(r) && !s.asked.contains(r))
            .collect()
    }

    /// 一批一批读提交改过的文件，读到多少先搜多少。本机没有的 revision 去问服务器。
    pub fn read_paths(&mut self, cx: &mut Context<Self>) {
        self.ask_rev_paths(cx);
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
                let mut result = work.await;
                if let Ok(list) = &mut result {
                    // 万一少给了几个也算读过：读完还有没读的会再来一轮，不能没完没了
                    let given: HashSet<String> = list.iter().map(|c| c.oid.clone()).collect();
                    let short = batch.iter().filter(|id| !given.contains(*id));
                    list.extend(short.map(|id| commit_paths::CommitPaths {
                        oid: id.clone(),
                        paths: Vec::new(),
                        truncated: false,
                    }));
                }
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
                // 读的时候图上又多了行
                if this.search.problem.is_none() {
                    this.read_paths(cx);
                }
                cx.notify();
            });
        }));
    }

    fn ask_rev_paths(&mut self, cx: &mut Context<Self>) {
        if self.search.asking.is_some() || !self.search.active() || self.unknown_revs().is_empty() {
            return;
        }
        let Some(repo) = self.repo_path() else { return };
        self.search.asking = Some(cx.spawn(async move |this, cx| {
            Self::read_rev_paths(&this, &repo, cx).await;
            let _ = this.update(cx, |this, cx| {
                this.search.asking = None;
                this.search.fetching = 0;
                // 读的时候图上又多了行
                this.ask_rev_paths(cx);
                cx.notify();
            });
        }));
    }

    #[cfg(test)]
    pub fn row_of(&self, id: &str) -> usize {
        let Load::Loaded(model) = &self.load else {
            panic!("没有图");
        };
        model.commits.iter().position(|c| c.id == id).unwrap()
    }

    /// 服务器一直不回话，给测试用。
    #[cfg(test)]
    pub fn hang_server(&mut self, cx: &mut Context<Self>) {
        self.search.asking = Some(cx.spawn(async |_, _| std::future::pending().await));
    }

    async fn read_rev_paths(this: &WeakEntity<Self>, repo: &str, cx: &mut AsyncApp) {
        let revs = this.update(cx, |this, _| match this.search.active() {
            true => this.unknown_revs(),
            false => Vec::new(),
        });
        let Some(revs) = revs.ok().filter(|revs| !revs.is_empty()) else {
            return;
        };
        let (path, all) = (repo.to_string(), revs.clone());
        let local = cx
            .background_executor()
            .spawn(async move { read_log_paths(&path, &all) })
            .await;
        // 本机没读到不算失败，去问服务器
        let left = this.update(cx, |this, cx| {
            this.search.take_revs(local.unwrap_or_default());
            this.refresh_search();
            cx.notify();
            let known = &this.search.rev_paths;
            let left = revs.into_iter().filter(|r| !known.contains_key(r));
            left.collect::<Vec<_>>()
        });
        let left = left.unwrap_or_default();
        for (ix, batch) in left.chunks(FETCH_CHUNK).enumerate() {
            let go_on = this.update(cx, |this, cx| {
                this.search.fetching = left.len() - ix * FETCH_CHUNK;
                cx.notify();
                this.search.active()
            });
            if !go_on.unwrap_or(false) {
                return;
            }
            let (path, ask) = (repo.to_string(), batch.to_vec());
            let result = cx
                .background_executor()
                .spawn(async move { fetch_log_paths(&path, &ask) })
                .await;
            let go_on = this.update(cx, |this, cx| {
                this.search.asked.extend(batch);
                let ok = result.is_ok();
                match result {
                    Ok(list) => this.search.take_revs(list),
                    Err(e) => this.search.svn_problem = Some(search::path_problem(&e.message)),
                }
                this.refresh_search();
                cx.notify();
                ok
            });
            if !go_on.unwrap_or(false) {
                return;
            }
        }
    }

    /// SVN 那边还缺哪些文件。
    pub fn svn_search_note(&self) -> Option<(String, u32)> {
        let s = &self.search;
        if !s.active() {
            return None;
        }
        if let Some(why) = &s.svn_problem {
            let text = format!("SVN 提交改的文件没读全：{why}");
            return Some((text, theme::WARN));
        }
        let n = s.fetching;
        (n > 0).then(|| {
            let text = format!("正在问服务器 {n} 个 SVN 提交改了哪些文件…");
            (text, theme::META)
        })
    }

    pub fn search_bar(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.search;
        let note = s.active().then(|| {
            let at = self.selected_row();
            let at = at.and_then(|row| s.hits.iter().position(|h| *h == row));
            match (s.hits.len(), at) {
                (0, _) if s.reading.is_some() || s.asking.is_some() => "正在找…".to_string(),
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
            .children(self.svn_search_note().map(|(text, color)| {
                let text = SharedString::from(text);
                let tip = text.clone();
                div()
                    .id("svn-search-note")
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(color))
                    .child(text)
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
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
