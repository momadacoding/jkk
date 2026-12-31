//! 打开一个还没初始化的 SVN 工作副本时，标签页里的初始化页。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::svn_init::{
    init_hybrid_with, init_preflight, GitignoreChoice, InitPreflight, InitReport, InitRequest,
};
use jkk_core::error::GitError;
use jkk_view::svn::health::{Note, Tone};
use jkk_view::svn::setup::{
    blocked, conflicts_note, done_notes, failed, mark_dirs, needs_another_look, parse_dirs,
    parse_extensions,
};

use crate::{theme, JkkWindow};

const WIDTH: f32 = 720.;
const STEPS: [&str; 3] = ["选择范围", "确认并建库", "完成"];

#[derive(Clone)]
struct Scope {
    dirs: Vec<String>,
    extensions: Vec<String>,
}

enum Page {
    Choose,
    /// 查过了：范围和查出来的
    Confirm(Scope, InitPreflight),
    Done(InitReport),
}

pub struct Setup {
    owner: WeakEntity<JkkWindow>,
    repo: String,
    dirs: Entity<TextareaState>,
    extensions: Entity<InputState>,
    page: Page,
    /// 正在做的事
    busy: Option<&'static str>,
    error: Option<GitError>,
    /// 尊重已有的 `.gitignore`
    respect: bool,
}

impl Setup {
    pub fn new(
        owner: WeakEntity<JkkWindow>,
        repo: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let dirs = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(5)
                .placeholder("Assets/Scripts\nAssets/Editor")
        });
        let extensions = cx.new(|cx| InputState::new(window, cx));
        extensions.update(cx, |s, cx| s.set_value(".cs", window, cx));
        cx.observe(&dirs, |_, _, cx| cx.notify()).detach();
        cx.observe(&extensions, |_, _, cx| cx.notify()).detach();
        Setup {
            owner,
            repo,
            dirs,
            extensions,
            page: Page::Choose,
            busy: None,
            error: None,
            respect: false,
        }
    }

    pub fn busy(&self) -> bool {
        self.busy.is_some()
    }

    #[cfg(test)]
    pub fn pretend_busy(&mut self, on: bool) {
        self.busy = on.then_some("");
    }

    #[cfg(test)]
    pub fn fill(&self, dirs: &str, extensions: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.dirs.update(cx, |s, cx| s.set_value(dirs, window, cx));
        self.extensions
            .update(cx, |s, cx| s.set_value(extensions, window, cx));
    }

    /// 在第几步，和这一步说的错误或冲突。
    #[cfg(test)]
    pub fn shown(&self) -> (usize, Option<String>, Vec<String>) {
        let error = self.error.as_ref().map(|e| e.code.clone());
        let conflicts = |f: &InitPreflight| {
            let paths = f.gitignore_conflicts.iter().map(|c| c.path.clone());
            paths.collect()
        };
        match &self.page {
            Page::Choose => (0, error, Vec::new()),
            Page::Confirm(_, found) => (1, error, conflicts(found)),
            Page::Done(_) => (2, error, Vec::new()),
        }
    }

    fn scope(&self, cx: &App) -> Scope {
        Scope {
            dirs: parse_dirs(&self.dirs.read(cx).value()),
            extensions: parse_extensions(&self.extensions.read(cx).value()),
        }
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        let mut scope = self.scope(cx);
        if self.busy.is_some() || scope.dirs.is_empty() || scope.extensions.is_empty() {
            return;
        }
        self.busy = Some("正在检查，大的工作副本要等一会儿…");
        self.error = None;
        cx.notify();
        let repo = self.repo.clone();
        let work = cx.background_executor().spawn(async move {
            let root = std::path::Path::new(&repo);
            scope.dirs = mark_dirs(scope.dirs, |d| root.join(d).is_dir());
            // svn 自己的说法是英文，还夹着整条路径
            let mut gone = scope.dirs.iter().filter(|d| !root.join(d).exists());
            if let Some(first) = gone.next() {
                let rest = gone.map(|d| format!("、{d}")).collect::<String>();
                return Err(GitError::new(
                    "setup_no_such_path",
                    format!("工作副本里没有 {first}{rest}\n从工作副本的根目录写起，例如 Assets/Scripts。"),
                ));
            }
            init_preflight(&repo, &scope.dirs, &scope.extensions).map(|found| (scope, found))
        });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                match found {
                    Ok((scope, found)) => {
                        this.respect = false;
                        this.page = Page::Confirm(scope, found);
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn build(&mut self, cx: &mut Context<Self>) {
        let Page::Confirm(scope, found) = &self.page else {
            return;
        };
        let conflicts = &found.gitignore_conflicts;
        if self.busy.is_some() || blocked(conflicts, self.respect).is_some() {
            return;
        }
        let choice = GitignoreChoice {
            // 没有冲突时看不到这个勾，它就不能生效
            respect: self.respect && !conflicts.is_empty(),
            acknowledged: conflicts.iter().map(|c| c.path.clone()).collect(),
        };
        let (repo, asked) = (self.repo.clone(), scope.clone());
        self.busy = Some("正在建库。文件多的话要几分钟甚至更久，做完之前不要关掉 jkk…");
        self.error = None;
        cx.notify();
        // detach：标签页关了也要做完，停在半路会留下一个打不开的 .git
        let work = cx.background_executor().spawn(async move {
            let req = InitRequest {
                repo_root: repo.clone(),
                whitelist: asked.dirs.clone(),
                extensions: asked.extensions.clone(),
            };
            let done = init_hybrid_with(&req, &choice).map_err(|e| left_behind(&repo, e));
            // 冒出了没给用户看过的 .gitignore：把新清单一起带回去
            let again = match &done {
                Err(e) if needs_another_look(e) => {
                    init_preflight(&repo, &asked.dirs, &asked.extensions).ok()
                }
                _ => None,
            };
            (done, again)
        });
        cx.spawn(async move |this, cx| {
            let (done, again) = work.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                if let (Page::Confirm(_, found), Some(again)) = (&mut this.page, again) {
                    *found = again;
                }
                match done {
                    Ok(report) => this.page = Page::Done(report),
                    Err(e) => {
                        let why = format!("没有初始化好：{}", failed(&e).title);
                        let _ = this
                            .owner
                            .update(cx, |owner, cx| owner.say_if_unseen(&why, cx));
                        this.error = Some(e);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reopen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.repo.clone();
        let _ = self
            .owner
            .update(cx, |owner, cx| owner.start_load(repo.into(), window, cx));
    }

    fn choose(&self, cx: &mut Context<Self>) -> Div {
        let scope = self.scope(cx);
        let off = self.busy.is_some();
        let known = if scope.extensions.is_empty() {
            "还没有填扩展名".to_string()
        } else {
            format!("会收：{}", scope.extensions.join("   "))
        };
        column()
            .child("jkk 会在这个 SVN 工作副本里建一个 git 仓库，只管你选的那些文件。之后可以在本地分支上提交，再交到 SVN。这一步不往 SVN 提交，也不改 SVN 里的文件。")
            .child(
                column()
                    .gap(px(6.))
                    .child(heading("交给 git 管的目录"))
                    .child(dim("一行一个，从工作副本的根目录写起。也可以写单个文件。"))
                    .child(Textarea::new(&self.dirs).disabled(off)),
            )
            .child(
                column()
                    .gap(px(6.))
                    .child(heading("收哪些扩展名"))
                    .child(dim("用逗号、顿号或空格分隔。* 表示全收。"))
                    .child(Input::new(&self.extensions).disabled(off))
                    .child(dim(known)),
            )
            .children(self.outcome())
            .child(
                actions().child(
                    Button::new("setup-check")
                        .label("检查工作副本")
                        .primary()
                        .disabled(off || scope.dirs.is_empty() || scope.extensions.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
                ),
            )
    }

    fn confirm(&self, scope: &Scope, found: &InitPreflight, cx: &mut Context<Self>) -> Div {
        let off = self.busy.is_some();
        let conflicts = &found.gitignore_conflicts;
        let why = blocked(conflicts, self.respect);
        let stop = why.is_some();
        // 在别处（比如正式版）建好了：再建只会一直失败
        let exists = self.error.as_ref();
        let exists = exists.is_some_and(|e| e.code == "svn_already_initialized");
        column()
            .child(
                column()
                    .gap(px(6.))
                    .child(heading("检查通过"))
                    .child(format!("目录：{}", scope.dirs.join("、")))
                    .child(format!("扩展名：{}", scope.extensions.join("、")))
                    .child(format!("SVN 仓库：{}", found.preflight.repos_root))
                    .child(format!("从 r{} 开始", found.preflight.node_rev)),
            )
            .children(conflicts_note(conflicts).map(|n| {
                column()
                    .child(note("setup-conflicts", &n))
                    .child(
                        Checkbox::new("setup-respect")
                            .label("尊重已有的 .gitignore 规则")
                            .checked(self.respect)
                            .disabled(off)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.respect = *on;
                                cx.notify();
                            })),
                    )
                    .child(
                        column()
                            .gap(px(6.))
                            .child(dim("不勾：上面这些 .gitignore 改名为 .gitignore.jkk-disabled 停用，文件照样交给 git 管。"))
                            .child(dim("勾上：被它们挡掉的文件不交给 git 管，以后更新、提交也一样。")),
                    )
                    .children(why.map(|w| div().text_color(rgb(theme::ERROR)).child(w)))
            }))
            .child(dim("建库会新建 .git，切到 work 分支。没做成会自动退回原样。"))
            .children(self.outcome())
            .child(
                actions()
                    .child(
                        Button::new("setup-back")
                            .label("上一步")
                            .disabled(off)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.page = Page::Choose;
                                this.error = None;
                                cx.notify();
                            })),
                    )
                    .child(if exists {
                        Button::new("setup-open")
                            .label("打开")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.reopen(window, cx)))
                    } else {
                        Button::new("setup-build")
                            .label("建库")
                            .primary()
                            .disabled(off || stop)
                            .on_click(cx.listener(|this, _, _, cx| this.build(cx)))
                    }),
            )
    }

    fn done(&self, report: &InitReport, cx: &mut Context<Self>) -> Div {
        let notes = done_notes(report);
        column()
            .child(column().gap(px(6.)).child(heading("建好了")).child(format!(
                "第一条基线是 r{}，在 svn/base 分支上。现在在 work 分支，可以直接开始改。",
                report.node_rev
            )))
            .children(
                notes
                    .iter()
                    .enumerate()
                    .map(|(ix, n)| note(("setup-note", ix), n)),
            )
            .child(
                actions().child(
                    Button::new("setup-open")
                        .label("打开仓库")
                        .primary()
                        .on_click(cx.listener(|this, _, window, cx| this.reopen(window, cx))),
                ),
            )
    }

    /// 正在做什么，或者上一次为什么没成。
    fn outcome(&self) -> Option<AnyElement> {
        if let Some(busy) = self.busy {
            return Some(dim(busy).into_any_element());
        }
        let e = self.error.as_ref()?;
        Some(note("setup-error", &failed(e)).into_any_element())
    }
}

/// 引擎删不掉自己刚建的 `.git` 时不吭声（杀毒软件正占着里面的文件）。
fn left_behind(repo: &str, mut e: GitError) -> GitError {
    let elsewhere = ["svn_already_initialized", "svn_unconfigured_git"].contains(&e.code.as_str());
    if !elsewhere && std::path::Path::new(repo).join(".git").exists() {
        e.message
            .push_str("\n\n刚建的 .git 没能删干净，可能有别的程序正占着。把它移走再重试。");
    }
    e
}

fn column() -> Div {
    div().flex().flex_col().gap(px(16.))
}

fn actions() -> Div {
    div().flex().justify_end().gap(px(8.))
}

fn heading(text: &'static str) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text)
}

fn dim(text: impl Into<SharedString>) -> Div {
    div().text_color(rgb(theme::MID)).child(text.into())
}

fn note(id: impl Into<ElementId>, n: &Note) -> impl IntoElement {
    let color = match n.tone {
        Tone::Good => theme::ADDED,
        Tone::Warn => theme::WARN,
        Tone::Bad => theme::ERROR,
    };
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(10.))
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(theme::BORDER))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(color))
                .child(n.title.clone()),
        )
        .when(!n.detail.is_empty(), |d| {
            // 可能有几百行：自己滚，按钮不会被顶出去
            d.child(
                div().id(id).max_h(px(220.)).overflow_y_scroll().children(
                    n.detail
                        .lines()
                        .map(|l| div().min_h(px(18.)).child(l.to_string())),
                ),
            )
        })
}

impl Render for Setup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (at, page) = match &self.page {
            Page::Choose => (0, self.choose(cx)),
            Page::Confirm(scope, found) => (1, self.confirm(scope, found, cx)),
            Page::Done(report) => (2, self.done(report, cx)),
        };
        let steps = STEPS.iter().enumerate().map(|(ix, name)| {
            let color = if ix == at { theme::FG } else { theme::META };
            div()
                .text_color(rgb(color))
                .when(ix == at, |d| d.font_weight(FontWeight::SEMIBOLD))
                .child(format!("{}. {name}", ix + 1))
        });
        div()
            .id("setup")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                column()
                    .w(px(WIDTH))
                    .max_w_full()
                    .mx_auto()
                    .p(px(24.))
                    .text_size(px(13.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("把这个 SVN 工作副本交给 git 管"),
                    )
                    .child(div().flex().gap(px(24.)).children(steps))
                    .child(page),
            )
    }
}
