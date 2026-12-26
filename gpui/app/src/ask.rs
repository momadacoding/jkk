//! 两种通用的框：确认，和填一个名字。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use jkk_view::changes::confirm::Confirm;

use crate::theme;

/// 清单超过这么多行就只画看得见的，否则几万个文件的确认框要卡很久才弹出来。
const PLAIN_LINES: usize = 200;

/// 弹确认框。Enter 只关框，要继续必须去按那个按钮。
pub fn confirm(
    confirm: Confirm,
    danger: bool,
    window: &mut Window,
    cx: &mut App,
    on_ok: impl Fn(&mut Window, &mut App) + 'static,
) {
    let on_ok = Rc::new(on_ok);
    let Confirm {
        title,
        message,
        warning,
        ok,
    } = confirm;
    let lines = message.lines().map(|l| (l.to_string(), false));
    let red = warning.iter().flat_map(|w| {
        std::iter::once((String::new(), true)).chain(w.lines().map(|l| (l.to_string(), true)))
    });
    let lines: Rc<Vec<(SharedString, bool)>> =
        Rc::new(lines.chain(red).map(|(l, red)| (l.into(), red)).collect());
    let long = (lines.len() > PLAIN_LINES)
        .then(|| ListState::new(lines.len(), ListAlignment::Top, px(200.)));
    window.open_alert_dialog(cx, move |alert, _, _| {
        let on_ok = on_ok.clone();
        let line = |(text, red): &(SharedString, bool)| {
            div()
                .min_h(px(18.))
                .text_color(rgb(if *red { theme::ERROR } else { theme::FG }))
                .child(text.clone())
        };
        // 文件可能很多：内容自己滚，按钮始终看得见
        let body = match &long {
            Some(state) => {
                let lines = lines.clone();
                div()
                    .h(px(320.))
                    .child(
                        list(state.clone(), move |ix, _, _| {
                            div().children(lines.get(ix).map(line)).into_any_element()
                        })
                        .size_full(),
                    )
                    .into_any_element()
            }
            None => div()
                .id("confirm-message")
                .max_h(px(320.))
                .overflow_y_scroll()
                .children(lines.iter().map(line))
                .into_any_element(),
        };
        let button = Button::new("confirm-ok").label(ok);
        let button = if danger {
            button.danger()
        } else {
            button.primary()
        };
        alert
            .width(px(560.))
            .title(title.clone())
            .child(body)
            // 控件把 Enter 固定绑在「确定」上，不管焦点在哪个按钮。危险操作不能一个 Enter 就过去：
            // 这里让它只关框，要继续必须去按那个按钮
            .on_ok(|_, _, _| true)
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("confirm-cancel")
                            .label("取消")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(button.on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        on_ok(window, cx);
                    })),
            )
    });
}

pub struct Prompt {
    pub title: String,
    pub message: String,
    /// 预填的内容，打开时整段选中
    pub value: String,
    pub ok: &'static str,
    /// 填的不能用时说出原因，框留着让人改
    pub check: Option<Check>,
}

pub type Check = Rc<dyn Fn(&str) -> Option<String>>;

/// 填一个名字。去掉首尾空白后是空的就不提交；Enter 等于按确定。
pub fn prompt(
    prompt: Prompt,
    window: &mut Window,
    cx: &mut App,
    on_ok: impl Fn(String, &mut Window, &mut App) + 'static,
) {
    let on_ok = Rc::new(on_ok);
    let input = cx.new(|cx| InputState::new(window, cx));
    input.update(cx, |s, cx| s.set_value(prompt.value.clone(), window, cx));
    let problem: Rc<RefCell<Option<String>>> = Rc::default();
    let submit = {
        let (input, problem, check) = (input.clone(), problem.clone(), prompt.check.clone());
        move |window: &mut Window, cx: &mut App| {
            let state = input.read(cx);
            // 输入法正在组字时，这个 Enter 是选字
            if state.is_composing() {
                return false;
            }
            let name = state.value().trim().to_string();
            let why = check.as_ref().and_then(|check| check(&name));
            let bad = why.is_some();
            *problem.borrow_mut() = why;
            window.refresh();
            if bad {
                return false;
            }
            if name.is_empty() {
                return false;
            }
            window.close_dialog(cx);
            on_ok(name, window, cx);
            true
        }
    };
    let shown = input.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let (by_key, by_button) = (submit.clone(), submit.clone());
        dialog
            .width(px(480.))
            .title(prompt.title.clone())
            // 填到一半点到框外不该把字丢掉
            .overlay_closable(false)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(prompt.message.clone())
                    .child(Input::new(&shown))
                    .children(
                        problem
                            .borrow()
                            .clone()
                            .map(|why| div().text_color(rgb(theme::ERROR)).child(why)),
                    ),
            )
            .on_ok(move |_, window, cx| {
                by_key(window, cx);
                // 提交时自己关过了；再让控件关一次会关到下面那个框
                false
            })
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("prompt-cancel")
                            .label("取消")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("prompt-ok")
                            .label(prompt.ok)
                            .primary()
                            .on_click(move |_, window, cx| {
                                by_button(window, cx);
                            }),
                    ),
            )
    });
    // 开框时焦点给了框本身，要在它之后再给输入框
    input.update(cx, |s, cx| {
        s.focus(window, cx);
        s.select_all(window, cx);
    });
}

/// 开着的右键菜单。这时不出悬停提示，否则会盖在菜单上。
#[derive(Default)]
pub struct OpenMenu(Option<(WeakEntity<PopupMenu>, Subscription)>);

impl OpenMenu {
    /// 那一行刷新没了时菜单跟着消失，不会通知，所以还要看它在不在。
    pub fn is_open(&self) -> bool {
        self.0.as_ref().is_some_and(|(m, _)| m.upgrade().is_some())
    }

    /// `closed` 是对它关闭事件的订阅。
    pub fn opened(&mut self, menu: &Entity<PopupMenu>, closed: Subscription) {
        self.0 = Some((menu.downgrade(), closed));
    }

    pub fn closed(&mut self) {
        self.0 = None;
    }
}
