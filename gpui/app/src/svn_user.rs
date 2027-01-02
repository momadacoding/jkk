//! 跟进报告底下那一行：我的 SVN 用户名。规则在 `jkk_view::svn::sheet::AskUser`。

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use jkk_core::engine::svn_config::set_svn_user;
use jkk_core::engine::svn_follow_mark::svn_user_info;
use jkk_view::svn::sheet::AskUser;

use crate::theme;

pub struct SvnUser {
    repo: String,
    /// 整行的，用来看焦点在不在里面
    row: FocusHandle,
    /// 查完、而且该问时才有
    name: Option<Entity<InputState>>,
    /// 配置里已经有一个，空着保存才有东西可清
    configured: bool,
    saving: bool,
    /// 存成了说什么，或者为什么没存成
    result: Option<Result<&'static str, String>>,
}

impl SvnUser {
    pub fn new(repo: String, ask: AskUser, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = repo.clone();
        let work = cx
            .background_executor()
            // 读不出来按不知道处理：报告本身不靠它
            .spawn(async move { svn_user_info(&path).ok() });
        cx.spawn_in(window, async move |this, cx| {
            let info = work.await;
            let (configured, detected) = info.map_or((None, None), |i| (i.configured, i.detected));
            let has = configured.is_some();
            let known = configured.or(detected);
            if !ask.needed(known.as_deref()) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.configured = has;
                this.show(known.unwrap_or_default(), window, cx);
            });
        })
        .detach();
        SvnUser {
            repo,
            row: cx.focus_handle(),
            name: None,
            configured: false,
            saving: false,
            result: None,
        }
    }

    fn show(&mut self, known: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("提交 SVN 时用的用户名，例如 alice")
                .default_value(known)
        });
        cx.subscribe(&name, |this, name, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } if !name.read(cx).is_composing() => this.save(cx),
            InputEvent::Change => {
                this.result = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        self.name = Some(name);
        cx.notify();
    }

    /// 弹框收到了回车。焦点在这一行里时是要保存，返回 true，不关框。
    pub fn took_enter(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if !self.row.contains_focused(window, cx) {
            return false;
        }
        // 在输入框里时它自己会来存；焦点在按钮上时，弹框把回车截走了，按钮收不到
        let typing = self.name.as_ref();
        if !typing.is_some_and(|n| n.focus_handle(cx).is_focused(window)) {
            self.save(cx);
        }
        true
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.name.as_ref().filter(|_| !self.saving) else {
            return;
        };
        let (repo, user) = (self.repo.clone(), name.read(cx).value().to_string());
        let empty = user.trim().is_empty();
        if empty && !self.configured {
            return;
        }
        let done = if empty {
            "已清除，以后按登录 SVN 的用户名判断。"
        } else {
            "已保存，下次跟进时生效。"
        };
        (self.saving, self.result) = (true, None);
        cx.notify();
        let work = cx
            .background_executor()
            .spawn(async move { set_svn_user(&repo, &user) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                if result.is_ok() {
                    this.configured = !empty;
                }
                this.result = Some(result.map(|()| done).map_err(|e| e.message));
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for SvnUser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(name) = &self.name else {
            return div();
        };
        let result = self.result.as_ref().map(|r| match r {
            Ok(said) => div().text_color(rgb(theme::ADDED)).child(*said),
            Err(why) => div().text_color(rgb(theme::ERROR)).child(why.clone()),
        });
        let input = div()
            .id("svn-user-name")
            .flex_1()
            .min_w_0()
            .child(Input::new(name).small().disabled(self.saving))
            .test_support();
        let save = Button::new("svn-user-save")
            .small()
            .label("保存")
            .disabled(self.saving || (!self.configured && name.read(cx).value().trim().is_empty()))
            .on_click(cx.listener(|this, _, _, cx| this.save(cx)));
        div()
            // 弹框打开时焦点落在第一个能聚焦的上：整行排到按钮后面，免得随手一个回车就存了
            .track_focus(&self.row)
            .tab_group()
            .tab_index(1)
            .mt(px(12.))
            .pt(px(10.))
            .border_t_1()
            .border_color(rgb(theme::BORDER))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("我的 SVN 用户名"),
            )
            .child(div().text_color(rgb(theme::MID)).child(AskUser::WHY))
            .child(div().flex().gap(px(6.)).child(input).child(save))
            .children(result)
    }
}
