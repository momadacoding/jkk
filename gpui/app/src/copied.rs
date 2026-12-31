//! 复制：写剪贴板，再在窗口底部说一声「已复制…」，过一会儿自己收起。

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::*;

use crate::icons::icon;
use crate::theme;

const SHOWN: Duration = Duration::from_millis(1800);

/// 最近一次复制了什么。窗口外框看着它。
#[derive(Default)]
pub struct Copied {
    said: Option<(SharedString, SharedString)>,
    /// 第几次复制：上一次的计时到点时，不能收掉这一次的
    seq: u64,
}

impl Global for Copied {}

/// `what`：复制的是什么，接在「已复制」后面。
pub fn copy(what: &str, text: String, cx: &mut App) {
    // 多行的只露第一行：这里是确认复制到了，不是看内容
    let first = text.lines().next().unwrap_or_default().to_string();
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    let state = cx.default_global::<Copied>();
    state.said = Some((format!("已复制{what}").into(), first.into()));
    state.seq += 1;
    let seq = state.seq;
    cx.spawn(async move |cx| {
        cx.background_executor().timer(SHOWN).await;
        cx.update(|cx| {
            if cx.global::<Copied>().seq == seq {
                cx.global_mut::<Copied>().said = None;
            }
        });
    })
    .detach();
}

/// 浮在状态栏上面，不挤动别的东西。
pub fn toast(cx: &App) -> Option<Div> {
    let (title, text) = cx.try_global::<Copied>()?.said.clone()?;
    Some(
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(38.))
            .flex()
            .justify_center()
            .child(
                div()
                    .max_w(px(560.))
                    .px(px(14.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .bg(rgb(theme::RAISED))
                    .border_1()
                    .border_color(rgb(theme::BORDER))
                    .shadow_lg()
                    .child(icon(IconName::Check, 14.).text_color(rgb(theme::ADDED)))
                    .child(div().flex_none().child(title))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(theme::META))
                            .child(text),
                    ),
            ),
    )
}

#[cfg(test)]
pub fn said(cx: &App) -> Option<String> {
    let said = cx.try_global::<Copied>()?.said.as_ref();
    said.map(|(title, text)| format!("{title} {text}"))
}
