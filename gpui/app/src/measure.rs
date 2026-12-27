//! 量自己有多宽。分栏能拖，窗口多宽说明不了这一块多宽。

use gpui_kit::*;

/// 铺满父元素（要 `relative`）、看不见的一层：每次排完版报一次宽度。
/// `set` 返回 true 是跨过了某个界限，要按新的宽度再画一遍。
pub fn width_probe<T: 'static>(
    view: WeakEntity<T>,
    set: impl Fn(&mut T, f32) -> bool + 'static,
) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let width = f32::from(bounds.size.width);
            let crossed = view.update(cx, |this, _| set(this, width)).unwrap_or(false);
            if crossed {
                // 正在画的这一帧里通知不算数
                window.defer(cx, move |_, cx| {
                    let _ = view.update(cx, |_, cx| cx.notify());
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}
