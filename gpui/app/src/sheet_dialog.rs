//! 报告、冲突这类内容长、带几个按钮的框。写什么由 `jkk_view::svn` 决定。

use std::rc::Rc;

use gpui_kit::component::button::{Button as KitButton, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::*;
use jkk_core::engine::external_tools_config::ExternalToolsConfig;
use jkk_view::changes::merge_tool::{tools_for, Job};
use jkk_view::svn::sheet::{Line, Pick, Sheet, Style};

use crate::file_menu::FileAsk;
use crate::svn_user::SvnUser;
use crate::{external, theme, JkkWindow};

type Run = Rc<dyn Fn(&mut JkkWindow, &mut Window, &mut Context<JkkWindow>)>;

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Plain,
    Primary,
    /// 能做但多半不该做：红字，单独放在最左边，免得顺手点到
    Risky,
}

pub struct Button {
    id: &'static str,
    label: &'static str,
    look: Look,
    run: Run,
}

impl Button {
    fn new(
        id: &'static str,
        label: &'static str,
        look: Look,
        run: impl Fn(&mut JkkWindow, &mut Window, &mut Context<JkkWindow>) + 'static,
    ) -> Self {
        Button {
            id,
            label,
            look,
            run: Rc::new(run),
        }
    }

    pub fn plain(
        id: &'static str,
        label: &'static str,
        run: impl Fn(&mut JkkWindow, &mut Window, &mut Context<JkkWindow>) + 'static,
    ) -> Self {
        Self::new(id, label, Look::Plain, run)
    }

    pub fn primary(
        id: &'static str,
        label: &'static str,
        run: impl Fn(&mut JkkWindow, &mut Window, &mut Context<JkkWindow>) + 'static,
    ) -> Self {
        Self::new(id, label, Look::Primary, run)
    }

    pub fn risky(
        id: &'static str,
        label: &'static str,
        run: impl Fn(&mut JkkWindow, &mut Window, &mut Context<JkkWindow>) + 'static,
    ) -> Self {
        Self::new(id, label, Look::Risky, run)
    }
}

/// 不超过这么多行就全画出来，高度跟着内容走：长句会换行，按行数估不准。
const DRAW_ALL: usize = 100;

/// `close`：不做任何事、只关框的那个按钮上的字。
pub fn open(
    owner: &JkkWindow,
    sheet: Sheet,
    close: &'static str,
    buttons: Vec<Button>,
    window: &mut Window,
    cx: &mut Context<JkkWindow>,
) {
    let (this, opened) = (cx.weak_entity(), owner.opened);
    // 里面有要照着敲的命令和备份编号
    let copy = format!("{}\n{}", sheet.title, sheet.plain());
    let Sheet {
        title,
        lines,
        ask_user,
    } = sheet;
    let user = ask_user.zip(owner.repo_path());
    let user = user.map(|(ask, repo)| cx.new(|cx| SvnUser::new(repo, ask, window, cx)));
    let lines = Rc::new(lines);
    // 报告可能有几百行，只画看得见的
    let state = ListState::new(lines.len(), ListAlignment::Top, px(200.));
    let buttons = Rc::new(buttons);
    // 重画很频繁，配置只在打开时读一次
    let tools = Rc::new(external::read_tools().ok());
    window.open_dialog(cx, move |dialog, window, _| {
        // 留出标题、按钮和窗口边上的空
        let tall = (window.viewport_size().height - px(260.)).clamp(px(160.), px(560.));
        let act = {
            let this = this.clone();
            move |run: Run, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| {
                    // 框开着时换了仓库
                    if this.opened == opened {
                        run(this, window, cx);
                    }
                });
            }
        };
        let shown = lines.clone();
        let picked = act.clone();
        let tools = tools.clone();
        let row = move |ix: usize| {
            let line = shown.get(ix)?;
            Some(draw(ix, line, tools.as_ref().as_ref(), picked.clone()))
        };
        let body = if lines.len() <= DRAW_ALL {
            div()
                .id("sheet-body")
                .max_h(tall)
                .overflow_y_scroll()
                .children((0..lines.len()).filter_map(row))
                .into_any_element()
        } else {
            let rows = list(state.clone(), move |ix, _, _| {
                div().children(row(ix)).into_any_element()
            });
            div().h(tall).child(rows.size_full()).into_any_element()
        };
        let copy = copy.clone();
        let copy = KitButton::new("sheet-copy")
            .label("复制")
            .on_click(move |_, _, cx| crate::copied::copy("全部内容", copy.clone(), cx));
        let close = KitButton::new("sheet-close").label(close);
        let close = if buttons.is_empty() {
            close.primary()
        } else {
            close
        };
        let draw_button = |b: &Button| {
            let (run, act) = (b.run.clone(), act.clone());
            let button = KitButton::new(b.id).label(b.label);
            let button = match b.look {
                Look::Plain => button,
                Look::Primary => button.primary(),
                // 画在最左边，但焦点最后才到它：弹框打开时焦点落在第一个按钮上
                Look::Risky => button.text_color(rgb(theme::ERROR)).tab_index(1),
            };
            button.on_click(move |_, window, cx| {
                window.close_dialog(cx);
                act(run.clone(), window, cx);
            })
        };
        let (risky, usual): (Vec<&Button>, Vec<&Button>) =
            buttons.iter().partition(|b| b.look == Look::Risky);
        dialog
            .width(px(720.))
            .title(title.clone())
            .overlay_closable(false)
            .child(body)
            .children(user.clone())
            .on_ok({
                let user = user.clone();
                move |_, window, cx| {
                    let took = |u: &Entity<SvnUser>| u.update(cx, |u, cx| u.took_enter(window, cx));
                    !user.as_ref().is_some_and(took)
                }
            })
            .footer(
                DialogFooter::new()
                    .children(
                        risky
                            .into_iter()
                            .map(|b| div().mr_auto().child(draw_button(b))),
                    )
                    .child(copy)
                    .child(close.on_click(|_, window, cx| window.close_dialog(cx)))
                    .children(usual.into_iter().map(draw_button)),
            )
    });
}

fn draw(
    ix: usize,
    line: &Line,
    tools: Option<&ExternalToolsConfig>,
    act: impl Fn(Run, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let color = match line.style {
        Style::Text | Style::Heading | Style::Mono => theme::FG,
        Style::Dim => theme::MID,
        Style::Good => theme::ADDED,
        Style::Bad => theme::ERROR,
    };
    let text = div()
        .flex_1()
        .min_w_0()
        .text_color(rgb(color))
        .child(line.text.clone());
    let text = match line.style {
        Style::Mono => text.font_family(theme::MONO_FONT),
        Style::Heading => text.font_weight(FontWeight::SEMIBOLD),
        _ => text,
    };
    let picks = line.picks.iter().enumerate().filter_map(|(n, pick)| {
        let id = SharedString::from(format!("sheet-{ix}-{n}"));
        let act = act.clone();
        let (label, closes, run): (_, _, Run) = match pick {
            Pick::Compare(target) => {
                let (first, others) = tools_for(tools?, target.file(), Job::Diff);
                let tool = first.or(others.first().copied())?.id.clone();
                let target = target.clone();
                let run = move |this: &mut JkkWindow, _: &mut Window, cx: &mut Context<_>| {
                    let ask = FileAsk::Compare {
                        tool: tool.clone(),
                        target: target.clone(),
                    };
                    this.on_file(&ask, cx);
                };
                ("对比", false, Rc::new(run))
            }
            Pick::Resolve(r) => {
                let label = r.label();
                let r = r.clone();
                let run = move |this: &mut JkkWindow, window: &mut Window, cx: &mut Context<_>| {
                    this.resolve_svn(r.clone(), window, cx);
                };
                (label, true, Rc::new(run))
            }
        };
        Some(
            KitButton::new(id)
                .xsmall()
                .label(label)
                .on_click(move |_, window, cx| {
                    if closes {
                        window.close_dialog(cx);
                    }
                    act(run.clone(), window, cx);
                }),
        )
    });
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_h(px(20.))
        .child(text)
        .children(picks)
}
