//! 在提交图里走动：↑ ↓ 换提交，标出并跳到合并点。

use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_view::graph::merge_target::{find_merge_target, MergeTarget};
use jkk_view::graph::model::{GraphModel, ROW_HEIGHT};
use jkk_view::graph::owners::WORKDIR_ID;
use jkk_view::refs::prs::PrIndex;

use crate::pages::Page;
use crate::{theme, JkkWindow, Load};

/// 焦点在这些地方时 ↑ ↓ 归它们：输入框挪光标，菜单换一项，diff 滚动。
const OWN_ARROWS: [&str; 4] = ["Input", "NumberInput", "PopupMenu", "Diff"];

/// 合并点在看得见的范围的哪一边。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Above,
    Below,
}

/// 选中的分支合到了哪个提交。
#[derive(Default)]
pub struct Merge {
    /// 照这几样算出来的，没变就不重算
    from: Option<(Option<String>, Rc<GraphModel>, Rc<PrIndex>)>,
    pub target: Option<MergeTarget>,
    /// 滚到看不见的地方去了
    side: Option<Side>,
}

/// `row` 露不全时在哪一边。
fn side_of(row: usize, scroll_top: f32, height: f32) -> Option<Side> {
    let top = row as f32 * ROW_HEIGHT;
    // 还没画过，不知道有多高
    if height <= 0. {
        None
    } else if top < scroll_top {
        Some(Side::Above)
    } else if top + ROW_HEIGHT > scroll_top + height {
        Some(Side::Below)
    } else {
        None
    }
}

/// 从第 `at` 行往上或往下一个提交。工作区那一行不是提交，跳过。
fn step(ids: &[&str], at: usize, up: bool) -> Option<usize> {
    let next = if up {
        at.checked_sub(1)?
    } else {
        at.checked_add(1)?
    };
    ids.get(next).filter(|id| **id != WORKDIR_ID).map(|_| next)
}

impl JkkWindow {
    /// 按了 ↑ 或 ↓。返回有没有用上。
    pub fn arrow(&mut self, up: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let taken = window
            .context_stack()
            .iter()
            .any(|c| OWN_ARROWS.iter().any(|name| c.contains(name)));
        // 右键菜单刚打开、还没画出来时，焦点还不在它那里
        if self.page != Page::Commits || taken || self.menu.is_open() {
            return false;
        }
        let Load::Loaded(model) = &self.load else {
            return false;
        };
        let ids: Vec<&str> = model.commits.iter().map(|c| c.id.as_str()).collect();
        let row = match &self.selected {
            // 正在看的是 stash 时不在图上
            // 收进 SVN 节点的本地提交也不在，从收着它的那个节点走
            Some(id) => {
                let id = model.delivered(id).map_or(id.as_str(), |(_, owner)| owner);
                let at = ids.iter().position(|c| *c == id);
                at.and_then(|at| step(&ids, at, up))
            }
            // 选着的提交被改写掉了，或者仓库刚有第一个提交：从当前提交开始
            None => (0..ids.len()).find(|ix| model.is_head(*ix)),
        };
        let Some(row) = row else {
            return false;
        };
        let Some(id) = ids.get(row).map(|id| id.to_string()) else {
            return false;
        };
        self.pick(&id, cx);
        // 只滚到刚好露出来：每按一下都居中的话，整张图跟着跳
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        true
    }

    /// 每次画之前调用。
    pub fn find_merge(&mut self) {
        let Load::Loaded(model) = &self.load else {
            self.merge = Merge::default();
            return;
        };
        let same = self.merge.from.as_ref().is_some_and(|(id, graph, prs)| {
            *id == self.selected && Rc::ptr_eq(graph, model) && Rc::ptr_eq(prs, &self.prs)
        });
        if same {
            return;
        }
        let target = self
            .selected
            .as_ref()
            .and_then(|id| find_merge_target(&model.commits, &model.refs, &self.prs, id));
        self.merge = Merge {
            from: Some((self.selected.clone(), model.clone(), self.prs.clone())),
            target,
            // 露没露出来等这一帧排完版再看
            side: self.merge.side,
        };
    }

    /// 列表排完版后看一眼合并点露出来没有。返回要不要重画。
    pub fn look_for_merge(&mut self) -> bool {
        let side = self.merge.target.as_ref().and_then(|t| {
            let list = &self.scroll.0.borrow().base_handle;
            let height = f32::from(list.bounds().size.height);
            side_of(t.row, -f32::from(list.offset().y), height)
        });
        std::mem::replace(&mut self.merge.side, side) != side
    }

    /// 合并点看不见时，在它那一侧放一个按钮：看不见的标记等于没有。
    pub fn merge_jump(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.merge.target.as_ref()?;
        let side = self.merge.side?;
        let (row, tip) = (target.row, target.tooltip());
        let button = div()
            .id("merge-jump")
            // 不挡住的话，这一下还会点到它底下那一行
            .occlude()
            .px(px(12.))
            .py(px(4.))
            .rounded(px(7.))
            .border_1()
            .border_color(rgb(theme::WARN_BORDER))
            .bg(rgb(theme::WARN_BG))
            .text_color(rgb(theme::WARN))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
            .child(match side {
                Side::Above => "↑ 合并点",
                Side::Below => "↓ 合并点",
            })
            .tooltip(move |window, cx| {
                let tip = format!("{tip}\n点一下滚到那里，选中的不变");
                Tooltip::new(tip).build(window, cx)
            })
            // 只滚动、不改选中：选中一变，标记就跟着没了
            .on_click(cx.listener(move |this, _, _, cx| {
                this.scroll.scroll_to_item(row, ScrollStrategy::Center);
                cx.notify();
            }))
            .test_support();
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .map(|d| match side {
                    Side::Above => d.top(px(8.)),
                    Side::Below => d.bottom(px(8.)),
                })
                .flex()
                .justify_center()
                .child(button)
                .into_any_element(),
        )
    }

    /// 合并点那一行上的标记。
    pub fn merge_badge(&self, row: usize) -> Option<Stateful<Div>> {
        let target = self.merge.target.as_ref().filter(|t| t.row == row)?;
        let tip = target.tooltip();
        Some(
            div()
                .id("merge-target")
                .flex_none()
                .px(px(6.))
                .rounded(px(3.))
                .border_1()
                .border_color(rgb(theme::WARN_BORDER))
                .bg(rgb(theme::WARN_BG))
                .text_color(rgb(theme::WARN))
                .text_size(px(10.))
                .line_height(px(16.))
                .child("合并点")
                .when(!self.menu.is_open(), |d| {
                    d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                }),
        )
    }

    #[cfg(test)]
    pub fn merge_side(&self) -> Option<Side> {
        self.merge.side
    }
}

#[cfg(test)]
mod tests {
    // 逐个导入：`*` 会带进 gpui 自己的 `test` 宏
    use super::{side_of, step, Side, ROW_HEIGHT, WORKDIR_ID};

    #[test]
    fn stepping_stops_at_both_ends_and_skips_the_working_tree() {
        let ids = [WORKDIR_ID, "a", "b"];
        assert_eq!(step(&ids, 1, false), Some(2));
        assert_eq!(step(&ids, 2, true), Some(1));
        assert_eq!(step(&ids, 1, true), None);
        assert_eq!(step(&ids, 2, false), None);
        // 空仓库、游离状态下没有工作区那一行
        assert_eq!(step(&["a"], 0, true), None);
        assert_eq!(step(&[], 0, false), None);
    }

    #[test]
    fn a_row_cut_off_by_the_edge_counts_as_out_of_sight() {
        let h = ROW_HEIGHT;
        assert_eq!(side_of(3, h, h * 5.), None);
        assert_eq!(side_of(0, 1., h * 5.), Some(Side::Above));
        assert_eq!(side_of(5, h, h * 5.), None);
        assert_eq!(side_of(5, h - 1., h * 5.), Some(Side::Below));
        assert_eq!(side_of(5, 0., 0.), None);
    }
}
