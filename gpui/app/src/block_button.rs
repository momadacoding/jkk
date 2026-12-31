//! diff 每一块标题行右边的按钮：只暂存、或只取消暂存这一块。
//!
//! `Diff` 控件的标题行放不了东西。能放的只有行号右边那一小格（gutter marker），所以把按钮挂在
//! 块第一行的那一格上，画的时候挪到上面的标题行去：横着贴住看得见的右边缘，横向滚动也不跟着走。

use std::rc::Rc;

use gpui_kit::component::diff::{DiffGutterMarker, DiffLinePosition, DiffSide};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_view::diff::blocks::{Anchor, Block};

use crate::theme;

/// 控件里标题行的高度（`h_6`）
const TITLE: Rems = rems(1.5);
/// 离右边缘多远，让开滚动条
const INSET: Pixels = px(14.);

type OnClick = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// 这一页的块按钮长什么样。
#[derive(Clone)]
pub struct BlockButtons {
    pub label: &'static str,
    /// 正在写，点了也没用
    pub off: bool,
    pub on_click: OnClick,
}

pub fn markers(path: &SharedString, blocks: &[Block]) -> Vec<DiffGutterMarker> {
    let marker = |(ix, block): (usize, &Block)| {
        let (side, line) = match block.at {
            Anchor::Old(line) => (DiffSide::Original, line),
            Anchor::New(line) => (DiffSide::Modified, line),
        };
        let at = DiffLinePosition::new(path.clone(), side, line as usize);
        DiffGutterMarker::new(("block", ix), at)
    };
    blocks.iter().enumerate().map(marker).collect()
}

impl BlockButtons {
    pub fn render(&self, marker: &DiffGutterMarker, blocks: &[Block]) -> AnyElement {
        let ElementId::NamedInteger(_, ix) = marker.id() else {
            return div().into_any_element();
        };
        let ix = *ix as usize;
        let titled = blocks.get(ix).is_some_and(|b| b.titled);
        let click = self.on_click.clone();
        let button = div()
            .id(marker.id().clone())
            .occlude()
            .px(px(8.))
            .rounded(px(4.))
            .bg(rgb(theme::RAISED))
            .font_family(theme::UI_FONT)
            .text_size(px(11.))
            .line_height(px(18.))
            .whitespace_nowrap()
            .child(self.label)
            .test_support()
            .map(|d| {
                if self.off {
                    return d.text_color(rgb(theme::META));
                }
                d.text_color(rgb(theme::FG))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
                    // 点按钮不能开始选文字
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |event, window, cx| {
                        // 双击的第二下会落到顶上来的下一块
                        if event.click_count() < 2 {
                            click(ix, window, cx);
                        }
                    })
            });
        Lifted {
            child: button.into_any_element(),
            titled,
        }
        .into_any_element()
    }
}

/// 自己占满那一小格，把 `child` 画到同一高度（或上面标题行）的最右边。
struct Lifted {
    child: AnyElement,
    titled: bool,
}

impl Element for Lifted {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            size: size(relative(1.).into(), relative(1.).into()),
            ..Style::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        cell: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let own = self
            .child
            .layout_as_root(AvailableSpace::min_size(), window, cx);
        let middle = if self.titled {
            cell.top() - TITLE.to_pixels(window.rem_size()) / 2.
        } else {
            cell.center().y
        };
        // 横向滚动时一格跟着走，看得见的范围不动
        let right = window.content_mask().bounds.right();
        let at = point(right - INSET - own.width, middle - own.height / 2.);
        self.child.prepaint_at(at, window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
