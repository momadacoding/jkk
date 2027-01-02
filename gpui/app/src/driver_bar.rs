//! 右边顶部的横幅：`.gitattributes` 要用的 merge driver 在本机没配好，或者有目录被
//! `svn:externals` 钉在旧版本。

use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::merge_drivers::check_merge_drivers;
use jkk_core::engine::svn_init::pinned_externals;
use jkk_core::engine::svn_sync::SyncVerdict;
use jkk_view::refs::merge_risk::{driver_notes, DriverNote};
use jkk_view::svn::baseline::pinned_note;

use crate::icons::icon;
use crate::{copied, theme, JkkWindow};

#[derive(Default)]
pub struct Drivers {
    pub notes: Vec<DriverNote>,
    /// 展开着看说明和示例
    open: bool,
    checking: Option<Task<()>>,
    pinned: Option<DriverNote>,
    finding_pinned: Option<Task<()>>,
    /// 上一次看时正在暂存、提交
    writing: bool,
}

impl JkkWindow {
    /// 每次读完图都查。规则和配置没变时引擎直接用上次的结果。
    pub fn check_drivers(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path() else { return };
        let work = cx
            .background_executor()
            .spawn(async move { driver_notes(&check_merge_drivers(&path)) });
        // 换仓库、又读了一次图时，上一次的连同任务一起丢掉
        self.drivers.checking = Some(cx.spawn(async move |this, cx| {
            let notes = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.drivers.notes != notes {
                    this.drivers.notes = notes;
                    cx.notify();
                }
            });
        }));
    }

    /// 打开 SVN 仓库时查一次：要问遍整个工作副本，不能每次变化都跑。
    pub fn check_pinned(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path() else { return };
        // 读不出来就不说：它只是提醒
        let work = cx
            .background_executor()
            .spawn(async move { pinned_note(&pinned_externals(&path).unwrap_or_default()) });
        self.drivers.finding_pinned = Some(cx.spawn(async move |this, cx| {
            let note = work.await;
            let _ = this.update(cx, |this, cx| {
                this.drivers.pinned = note;
                cx.notify();
            });
        }));
    }

    pub fn top_notes(&self) -> Vec<DriverNote> {
        // 已经被拽回去时，侧栏的横幅正在说这件事
        let reset = matches!(
            &self.svn_state.facts.status,
            Some(s) if matches!(s.verdict, SyncVerdict::PinnedReset { .. })
        );
        let pinned = self.drivers.pinned.iter().filter(|_| !reset);
        self.drivers.notes.iter().chain(pinned).cloned().collect()
    }

    /// 在这里暂存完不会重读图，可暂存进来的可能正好是第一个要用 driver 的文件。
    pub fn drivers_after_write(&mut self, cx: &mut Context<Self>) {
        let writing = self.local.read(cx).busy();
        if std::mem::replace(&mut self.drivers.writing, writing) && !writing {
            self.check_drivers(cx);
        }
    }

    pub fn driver_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (notes, open) = (self.top_notes(), self.drivers.open);
        let (first, more) = (notes.first()?, notes.len() - 1);
        let (bg, color, mark) = if first.severe {
            (theme::WARN_BG, theme::ERROR, IconName::TriangleAlert)
        } else {
            (theme::RAISED, theme::MID, IconName::Info)
        };
        let button = |id: ElementId, label: &'static str| {
            div()
                .id(id)
                .flex_none()
                .px(px(10.))
                .py(px(3.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(theme::BORDER))
                .bg(rgb(theme::RAISED))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
                .child(label)
                .test_support()
        };
        let toggle = button("driver-more".into(), if open { "收起" } else { "详情" });
        let line = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon(mark, 15.).text_color(rgb(color)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(first.title.clone()),
            )
            .when(more > 0 && !open, |d| {
                let text = format!("还有 {more} 条");
                d.child(div().flex_none().text_color(rgb(theme::MID)).child(text))
            })
            .child(div().flex_1())
            .child(toggle.on_click(cx.listener(|this, _, _, cx| {
                this.drivers.open = !this.drivers.open;
                cx.notify();
            })));
        let detail = |(ix, note): (usize, &DriverNote)| {
            // 第一条的标题已经写在上面那一行了
            let title = (ix > 0).then(|| {
                let title = div().font_weight(FontWeight::MEDIUM);
                title.child(note.title.clone())
            });
            let example = note.example.clone().map(|text| {
                let copy = text.clone();
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(rgb(theme::BG))
                            .font_family(theme::MONO_FONT)
                            .children(text.lines().map(|l| div().child(l.to_string()))),
                    )
                    .child(
                        button(("driver-copy", ix).into(), "复制示例")
                            .on_click(move |_, _, cx| copied::copy("配置示例", copy.clone(), cx)),
                    )
            });
            div()
                .pl(px(23.))
                .flex()
                .flex_col()
                .gap(px(5.))
                .children(title)
                .child(div().text_color(rgb(theme::MID)).child(note.detail.clone()))
                .children(example)
        };
        let details = notes.iter().enumerate().filter(|_| open).map(detail);
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px_3()
                .py(px(5.))
                .bg(rgb(bg))
                .text_color(rgb(theme::FG))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .child(line)
                .children(details),
        )
    }
}
