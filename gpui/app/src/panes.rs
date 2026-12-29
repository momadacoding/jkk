//! 能拖的分栏，拖到多大记在 `gpuiLayout.json` 里。存取的规则在 `jkk_view::shell::layout`。
//!
//! 只记用户拖出来的：窗口缩放时控件自己算出来的大小不该盖掉它。
//! 每个标签页各有一份，已经打开的不跟着别的标签页变，免得眼前的分栏自己跳。

use gpui_kit::component::resizable::{
    resizable_panel, ResizablePanel, ResizablePanelEvent, ResizableState,
};
use gpui_kit::*;

use crate::prefs_file;

/// 分栏里固定大小的那一块。另一块占剩下的。
pub struct Fixed {
    key: &'static str,
    /// 它是第几块
    ix: usize,
    /// 没拖过时多大
    size: f32,
    min: f32,
    max: f32,
    /// 至少给另一块留多少
    rest: f32,
}

/// 两块按比例分，窗口变大时一起变大。记的是后一块占多少。
pub struct Shared {
    key: &'static str,
    share: f32,
    /// 两块各自的下限
    min: [f32; 2],
}

pub const SIDE: Fixed = Fixed::new("side", 260., 160., 600., 400.);
pub const DETAIL_BELOW: Fixed = Fixed {
    ix: 1,
    ..Fixed::new("detailBelow", 420., 160., 1600., 80.)
};
pub const DETAIL_BESIDE: Shared = Shared {
    key: "detailBeside",
    share: 0.54,
    min: [320., 360.],
};
pub const COMMIT_FILES: Fixed = Fixed::new("commitFiles", 240., 160., 900., 160.);
pub const COMMIT_FILES_STACKED: Fixed = Fixed::new("commitFilesStacked", 140., 60., 600., 60.);
pub const TREE: Fixed = Fixed::new("tree", 240., 160., 900., 160.);
pub const TREE_STACKED: Fixed = Fixed::new("treeStacked", 180., 60., 600., 60.);
pub const CHANGES: Fixed = Fixed::new("changes", 340., 240., 900., 240.);
pub const CHANGES_LISTS: Shared = Shared {
    key: "changesLists",
    share: 0.5,
    min: [100., 100.],
};
pub const HISTORY: Fixed = Fixed::new("history", 360., 200., 900., 240.);

impl Fixed {
    const fn new(key: &'static str, size: f32, min: f32, max: f32, rest: f32) -> Self {
        Fixed {
            key,
            ix: 0,
            size,
            min,
            max,
            rest,
        }
    }

    /// 分栏一共 `whole` 大时最多拖到多大。还没量过时 `whole` 是 0。
    ///
    /// 在大窗口里拖宽了、再在小窗口里打开时，另一块不能被挤出窗口，连同中间那条拖动的线。
    fn cap(&self, whole: f32) -> f32 {
        if whole > 0. {
            (whole - self.rest).clamp(self.min, self.max)
        } else {
            self.max
        }
    }
}

/// 一处分栏的状态。状态自己拿着，不交给控件：只要有一帧没画，控件就会重置它。
pub struct Pane<S: 'static> {
    spec: &'static S,
    pub state: Entity<ResizableState>,
    /// 打开时读到的，第一次画的时候用
    saved: f32,
}

impl<S> Clone for Pane<S> {
    fn clone(&self) -> Self {
        Pane {
            spec: self.spec,
            state: self.state.clone(),
            saved: self.saved,
        }
    }
}

/// 拖完就记。`size` 从各块的大小算出要记的数。
fn remember(
    key: &'static str,
    size: impl Fn(&[Pixels]) -> Option<f32> + 'static,
    cx: &mut App,
) -> Entity<ResizableState> {
    let state = cx.new(|_| ResizableState::default());
    cx.subscribe(&state, move |state, _: &ResizablePanelEvent, cx| {
        if let Some(size) = size(state.read(cx).sizes()) {
            prefs_file::update_layout(|l| l.set_pane(key, size));
        }
    })
    .detach();
    state
}

impl Pane<Fixed> {
    pub fn new(spec: &'static Fixed, cx: &mut App) -> Self {
        let saved = prefs_file::layout().pane(spec.key).unwrap_or(spec.size);
        Pane {
            spec,
            state: remember(spec.key, |all| Some(f32::from(*all.get(spec.ix)?)), cx),
            saved: saved.clamp(spec.min, spec.max),
        }
    }

    /// 固定大小的那一块。
    pub fn panel(&self, cx: &App) -> ResizablePanel {
        let cap = self.spec.cap(self.state.read(cx).container_size().into());
        resizable_panel()
            .size(px(self.saved))
            .size_range(px(self.spec.min)..px(cap))
            .fixed()
    }
}

impl Pane<Shared> {
    pub fn new(spec: &'static Shared, cx: &mut App) -> Self {
        let share = |all: &[Pixels]| {
            let [a, b] = all else { return None };
            let (a, b) = (f32::from(*a), f32::from(*b));
            (a + b > 0.).then(|| b / (a + b))
        };
        let saved = prefs_file::layout().pane(spec.key).unwrap_or(spec.share);
        Pane {
            spec,
            state: remember(spec.key, share, cx),
            saved: saved.clamp(0.05, 0.95),
        }
    }

    pub fn panels(&self) -> [ResizablePanel; 2] {
        // 这个比例只管第一次画，量过之后控件按量到的大小画
        let panel = |min: f32, share: f32| {
            resizable_panel()
                .size_range(px(min)..Pixels::MAX)
                .flex_basis(relative(share))
        };
        let [first, second] = self.spec.min;
        [panel(first, 1. - self.saved), panel(second, self.saved)]
    }
}

#[cfg(test)]
mod tests {
    // 逐个导入：`*` 会带进 gpui 自己的 `test` 宏
    use super::Fixed;

    #[test]
    fn the_other_side_always_keeps_some_room() {
        let f = Fixed::new("x", 240., 160., 900., 200.);
        // 还没量过
        assert_eq!(f.cap(0.), 900.);
        assert_eq!(f.cap(2000.), 900.);
        assert_eq!(f.cap(700.), 500.);
        // 实在放不下时守住下限，不倒过来
        assert_eq!(f.cap(300.), 160.);
    }
}
