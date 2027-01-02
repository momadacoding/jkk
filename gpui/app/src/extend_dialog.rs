//! 纳入更多扩展名。先预览再纳入：纳入会移动基线，要先看到会收进多少文件、哪些本地改过。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::*;
use jkk_core::engine::svn_config::read_config;
use jkk_core::engine::svn_extend::{
    interrupted, preview_extensions, settle_interrupted, ExtensionsPreview, Listed,
};
use jkk_core::engine::svn_lock;
use jkk_core::error::GitError;
use jkk_view::svn::extensions::{blocking_label, extend_blocked, parse_input, preview_lines};

use crate::ops::Op;
use crate::svn_flow::{hold_baseline, SvnOp};
use crate::{theme, JkkWindow, Notice};

pub struct ExtendDialog {
    owner: WeakEntity<JkkWindow>,
    opened: u64,
    repo: String,
    /// 现在的清单。还没读到时为 None
    current: Option<Result<Vec<String>, String>>,
    input: Entity<InputState>,
    previewing: Option<Task<()>>,
    /// 预览的是哪几个扩展名，和结果。输入一改就不作数
    shown: Option<(Vec<String>, ExtensionsPreview)>,
    error: Option<String>,
    _loading: Task<()>,
}

/// 读现在的清单。上一次纳入没收尾时先收拾，不然清单和基线对不上。
pub fn load(repo: &str) -> Result<Vec<String>, GitError> {
    if interrupted(repo) {
        let _lock = hold_baseline(repo)?;
        settle_interrupted(repo)?;
    }
    Ok(read_config(repo)?.extensions)
}

fn preview(repo: &str, wanted: &[String]) -> Result<ExtensionsPreview, GitError> {
    // 登记着读：这时开始的同步会等它读完
    let _read = svn_lock::background_read(repo)?;
    preview_extensions(repo, wanted)
}

impl JkkWindow {
    pub fn ask_extensions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path() else { return };
        // 上一次没收尾的，基线必然对不上：照样打开，由框里说怎么收拾
        let why = extend_blocked(&self.svn_state.facts)
            .filter(|_| !interrupted(&repo))
            .map(str::to_string);
        if let Some(why) = why.or_else(|| self.must_wait("纳入", cx)) {
            self.notice = Some(Notice::passing(why));
            return cx.notify();
        }
        if !self.may_ask("纳入更多扩展名", window, cx) {
            return;
        }
        let (owner, opened) = (cx.weak_entity(), self.opened);
        let view = cx.new(|cx| ExtendDialog::new(owner, opened, repo, window, cx));
        let input = view.read(cx).input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .width(px(680.))
                .title("纳入更多扩展名")
                .overlay_closable(false)
                // Enter 由输入框自己接：它是预览，不是关框
                .on_ok(|_, _, _| false)
                .child(view.clone())
        });
        // 开框时焦点给了框本身，要在它之后再给输入框
        input.update(cx, |s, cx| s.focus(window, cx));
    }
}

impl ExtendDialog {
    fn new(
        owner: WeakEntity<JkkWindow>,
        opened: u64,
        repo: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("例如 .md, .cs.meta"));
        cx.subscribe(&input, |this, _, event, cx| match event {
            InputEvent::Change => {
                this.error = None;
                cx.notify();
            }
            InputEvent::PressEnter { .. } if !this.input.read(cx).is_composing() => {
                this.preview(cx);
            }
            _ => {}
        })
        .detach();
        let path = repo.clone();
        let work = cx.background_executor().spawn(async move { load(&path) });
        let loading = cx.spawn(async move |this, cx| {
            let current = work.await.map_err(|e| e.message);
            let _ = this.update(cx, |this, cx| {
                this.current = Some(current);
                cx.notify();
            });
        });
        ExtendDialog {
            owner,
            opened,
            repo,
            current: None,
            input,
            previewing: None,
            shown: None,
            error: None,
            _loading: loading,
        }
    }

    fn wanted(&self, cx: &App) -> Vec<String> {
        parse_input(&self.input.read(cx).value())
    }

    /// 眼前这份输入的预览。
    fn result(&self, cx: &App) -> Option<&ExtensionsPreview> {
        let wanted = self.wanted(cx);
        let (of, preview) = self.shown.as_ref()?;
        (*of == wanted).then_some(preview)
    }

    fn can_preview(&self, cx: &App) -> bool {
        matches!(self.current, Some(Ok(_)))
            && self.previewing.is_none()
            && !self.wanted(cx).is_empty()
            // 被挡住的处理完要能再看一次
            && self.result(cx).is_none_or(|p| p.blocking.total > 0)
    }

    fn preview(&mut self, cx: &mut Context<Self>) {
        if !self.can_preview(cx) {
            return;
        }
        let wanted = self.wanted(cx);
        let (repo, asked) = (self.repo.clone(), wanted.clone());
        let work = cx
            .background_executor()
            .spawn(async move { preview(&repo, &asked) });
        self.error = None;
        self.previewing = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.previewing = None;
                match result {
                    Ok(p) => this.shown = Some((wanted, p)),
                    // 途中改过输入的，说的是另一批，不用提
                    Err(e) if this.wanted(cx) == wanted => this.error = Some(e.message),
                    Err(_) => {}
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn take_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.result(cx).filter(|p| p.blocking.total == 0) else {
            return;
        };
        // 引擎整理过的那份，不是输入框里的原文
        let op = Op::Svn(SvnOp::Extend(p.added.clone()));
        let opened = self.opened;
        let why = self.owner.read_with(cx, |owner, cx| {
            if owner.opened == opened {
                owner.must_wait("纳入", cx)
            } else {
                Some("窗口里已经换了仓库".to_string())
            }
        });
        // 没开始就关掉框，填好的就白填了
        if let Ok(Some(why)) = why {
            self.error = Some(why);
            return cx.notify();
        }
        window.close_dialog(cx);
        // 做完要接着跟进，跟进会合并
        let _ = self
            .owner
            .update(cx, |owner, cx| owner.start_merge(op, window, cx));
    }
}

fn files(title: &str, list: &Listed<String>) -> Option<Div> {
    (list.total > 0).then(|| {
        let more = list.total > list.paths.len();
        div()
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(title.to_string()),
            )
            .children(list.paths.iter().map(|p| mono(p.clone())))
            .children(more.then(|| format!("…共 {} 个", list.total)))
    })
}

fn mono(text: String) -> Div {
    div().font_family(theme::MONO_FONT).child(text)
}

fn blocked(p: &ExtensionsPreview) -> Div {
    let more = p.blocking.total > p.blocking.paths.len();
    let rows = p.blocking.paths.iter();
    div()
        .child(div().text_color(rgb(theme::ERROR)).child(
            "这些文件在 SVN 里被删除、丢失、替换或冲突了，现在还不能纳入。先在 TortoiseSVN 里提交或还原它们：",
        ))
        .children(rows.map(|b| mono(format!("{}（{}）", b.path, blocking_label(&b.status)))))
        .children(more.then(|| format!("…共 {} 个", p.blocking.total)))
}

impl Render for ExtendDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (current, bad) = match &self.current {
            None => ("读取中…".to_string(), None),
            Some(Ok(list)) => (list.join("、"), None),
            Some(Err(why)) => ("读不出来".to_string(), Some(why.clone())),
        };
        let red = |text: String| div().text_color(rgb(theme::ERROR)).child(text);
        let result = self.result(cx);
        let stuck = result.is_some_and(|p| p.blocking.total > 0);
        let room = (f32::from(window.viewport_size().height) - 420.).clamp(100., 420.);
        let body = result.map(|p| {
            let page = div()
                .id("extend-result")
                .max_h(px(room))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(preview_lines(p));
            // 要先去处理的排在长清单前面
            let page = if stuck {
                page.child(blocked(p))
            } else {
                page.child(div().text_color(rgb(theme::MID)).child(
                    "纳入会按服务器的版本重建基线，再把当前分支跟进过去。磁盘上的文件不动，你改过的还是改过的样子。",
                ))
                .child(div().text_color(rgb(theme::MID)).child(
                    "其他本地分支能跟的也会一起跟进，跟不了的在结果里列出来。之后切到那些分支时，git 会从磁盘上删掉这类文件里你没改过的。",
                ))
            };
            page.children(files("你本地改过的", &p.modified))
                .children(files("已 svn add、还没提交的", &p.svn_added))
        });
        let main = if result.is_some() && !stuck {
            Button::new("extend-ok")
                .label("纳入")
                .primary()
                .on_click(cx.listener(|this, _, window, cx| this.take_in(window, cx)))
        } else {
            let busy = self.previewing.is_some();
            Button::new("extend-preview")
                .label(match (busy, stuck) {
                    (true, _) => "正在预览…",
                    (false, true) => "重新预览",
                    (false, false) => "预览",
                })
                .primary()
                .disabled(!self.can_preview(cx))
                .on_click(cx.listener(|this, _, _, cx| this.preview(cx)))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child("白名单目录里，扩展名在清单里的文件才归 jkk 管。")
            .child(
                div()
                    .text_color(rgb(theme::MID))
                    .child(format!("现在的清单：{current}")),
            )
            .children(bad.map(red))
            .child("要追加的扩展名，用逗号或空格隔开：")
            .child(Input::new(&self.input))
            .children(body)
            .children(self.error.clone().map(red))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("extend-cancel")
                            .label("取消")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(main),
            )
    }
}
