//! 从一个「仅本地」提交里选出要上服务器的文件，拆成它前面的一个普通提交。

use std::collections::HashSet;
use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::*;
use jkk_view::svn::local_only::{split_problem, REWRITES};

use crate::svn_flow::SvnOp;
use crate::{theme, JkkWindow};

const ROW: f32 = 26.;

pub struct SplitDialog {
    owner: WeakEntity<JkkWindow>,
    opened: u64,
    branch: String,
    commit: String,
    files: Vec<String>,
    chosen: HashSet<usize>,
    /// 点了「拆出」没能开始的原因
    busy: Option<String>,
}

/// 改的是哪次打开的仓库、哪条分支上的哪个提交；`which`：是哪个提交，给人看的。`files` 至少两个。
pub fn open(
    (opened, branch, commit): (u64, String, String),
    which: &str,
    files: Vec<String>,
    window: &mut Window,
    cx: &mut Context<JkkWindow>,
) {
    let owner = cx.weak_entity();
    let view = cx.new(|_| SplitDialog {
        owner,
        opened,
        branch,
        commit,
        files,
        chosen: HashSet::new(),
        busy: None,
    });
    let which = SharedString::from(which.to_string());
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .width(px(720.))
            .title("拆出部分文件上服务器")
            .overlay_closable(false)
            // 在勾选框上按 Enter 不该关框
            .on_ok(|_, _, _| false)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_weight(FontWeight::MEDIUM).child(which.clone()))
                    .child("勾出要上服务器的文件：它们拆成前面的一个普通提交，之后可以提交到 SVN。没勾的留在「仅本地」提交里。")
                    .child(div().text_color(rgb(theme::META)).child(REWRITES))
                    .child(view.clone()),
            )
    });
}

/// 文件名在前，放不下时截掉的是目录：行高固定，折行会压到下一行。
fn path_label(ix: usize, file: &str) -> impl IntoElement {
    let (dir, name) = file.rsplit_once('/').unwrap_or(("", file));
    let full = SharedString::from(file.to_string());
    div()
        .id(("split-path", ix))
        // 勾选框按内容给宽度，不写明就没有省略号；行高默认的会切掉字母下沿
        .w(px(650.))
        .line_height(px(ROW - 6.))
        .flex()
        .gap(px(8.))
        .child(
            div()
                .flex_none()
                .max_w(relative(0.7))
                .truncate()
                .child(name.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(theme::META))
                .child(dir.to_string()),
        )
        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
}

impl SplitDialog {
    fn problem(&self) -> Option<&'static str> {
        split_problem(self.files.len(), self.chosen.len())
    }

    fn rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<Div> {
        range
            .filter_map(|ix| {
                let file = self.files.get(ix)?;
                let check = Checkbox::new(("split-file", ix))
                    .accessibility_label(file.clone())
                    .child(path_label(ix, file))
                    .checked(self.chosen.contains(&ix))
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        if *on {
                            this.chosen.insert(ix);
                        } else {
                            this.chosen.remove(&ix);
                        }
                        this.busy = None;
                        cx.notify();
                    }));
                Some(div().h(px(ROW)).flex().items_center().child(check))
            })
            .collect()
    }

    fn split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.problem().is_some() {
            return;
        }
        let files = self.files.iter().enumerate();
        let files = files.filter(|(ix, _)| self.chosen.contains(ix));
        let op = SvnOp::SplitLocalOnly {
            branch: self.branch.clone(),
            commit: self.commit.clone(),
            files: files.map(|(_, f)| f.clone()).collect(),
        };
        let opened = self.opened;
        let started = self
            .owner
            .update(cx, |owner, cx| owner.start_split(opened, op, cx));
        // 没开始就关掉框，勾好的就白勾了
        if let Ok(Err(why)) = started {
            self.busy = Some(why);
            return cx.notify();
        }
        window.close_dialog(cx);
    }
}

impl Render for SplitDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 文件可能成千上万，只画看得见的
        let room = (f32::from(window.viewport_size().height) - 360.).clamp(80., 420.);
        #[allow(clippy::cast_precision_loss)] // 只用来算高度
        let tall = room.min(self.files.len() as f32 * ROW);
        let list = uniform_list(
            "split-files",
            self.files.len(),
            cx.processor(|this, range, _, cx| this.rows(range, cx)),
        );
        let problem = self.problem();
        let busy = self.busy.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().h(px(tall)).child(list.size_full()))
            .children(busy.map(|why| div().text_color(rgb(theme::ERROR)).child(why)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .children(problem.map(|why| div().text_color(rgb(theme::META)).child(why)))
                    .child(
                        Button::new("split-cancel")
                            .label("取消")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("split-ok")
                            .label(format!("拆出 {} 个文件", self.chosen.len()))
                            .primary()
                            .disabled(problem.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.split(window, cx))),
                    ),
            )
    }
}
