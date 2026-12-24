//! 对文件动手的入口：右键菜单、Delete 键、确认框，以及交给后台的那一步。
//!
//! 丢弃会删掉用户的改动，撤不回来。所以每条路都先过 [`LocalChanges::discard`] 的确认框，
//! 真正动手前再对一遍：确认框开着时文件可能又变了，用户答应的只是框里写的那些。

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use jkk_core::error::GitError;
use jkk_core::vcs;
use jkk_view::changes::confirm::{self, Confirm, Discard};
use jkk_view::changes::selection::{self, row_path, Click, Section};

use super::{index, write_index, LocalChanges};
use crate::theme;

/// 清单超过这么多行就只画看得见的，否则几万个文件的确认框要卡很久才弹出来。
const PLAIN_LINES: usize = 200;

/// 一次写操作。路径都是文件，文件夹已经展开。
#[derive(Clone)]
pub(super) enum Action {
    /// Unstaged 里的暂存，Staged 里的取消暂存
    Move(Section, Vec<String>),
    Discard(Section, Discard),
}

impl Action {
    pub(super) fn target(&self) -> (Section, &[String]) {
        match self {
            Action::Move(section, paths) => (*section, paths),
            Action::Discard(section, discard) => (*section, &discard.files),
        }
    }

    /// 在后台线程调用。
    pub(super) fn run(&self, repo: &str) -> Result<(), GitError> {
        match self {
            Action::Move(section, paths) => write_index(repo, *section, paths),
            Action::Discard(section, d) => discard_files(repo, *section, &d.files),
        }
    }
}

/// 不登记成自己的 index 写入：它还会改工作区，多刷新一次比漏掉变化好。
pub(super) fn discard_files(
    repo: &str,
    section: Section,
    paths: &[String],
) -> Result<(), GitError> {
    // 空路径在 git 里是「全部」。引擎也拦，这里不靠它
    if paths.is_empty() {
        return Ok(());
    }
    vcs::backend_for(repo)?.discard(paths, section == Section::Staged)
}

impl LocalChanges {
    /// 只丢有焦点的这个区里选中的。没有选中就什么都不做，不退回到右侧默认显示的那个文件。
    pub(super) fn discard_selected(
        &mut self,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selection.section != Some(section) {
            return;
        }
        let Some(loaded) = &self.loaded else { return };
        let paths = loaded.changes.selected_files(&self.selection);
        self.discard(section, &paths, window, cx);
    }

    fn discard(
        &mut self,
        section: Section,
        paths: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || self.too_busy(section, cx) {
            return;
        }
        let Some(loaded) = &self.loaded else { return };
        match confirm::discard(paths, section, &loaded.status) {
            Ok(Some(d)) => {
                self.ask(d.confirm.clone(), Action::Discard(section, d), window, cx);
            }
            Ok(None) => {}
            Err(why) => {
                self.write_error = Some(why);
                cx.notify();
            }
        }
    }

    /// 上一次写操作还没完：在区头说一声，不排队。
    fn too_busy(&mut self, section: Section, cx: &mut Context<Self>) -> bool {
        let busy = self.sync.busy();
        if busy {
            self.too_soon = Some(section);
            cx.notify();
        }
        busy
    }

    /// 在确认框里点了继续。
    fn confirmed(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.too_busy(action.target().0, cx) {
            return;
        }
        if let (Action::Discard(section, shown), Some(loaded)) = (&action, &self.loaded) {
            let now = confirm::discard(&shown.files, *section, &loaded.status);
            if now.as_ref().ok().and_then(Option::as_ref) != Some(shown) {
                // 框里写的已经不对了，按现在的样子重新问
                let (section, files) = (*section, shown.files.clone());
                self.discard(section, &files, window, cx);
                return;
            }
        }
        self.write(action, cx);
    }

    pub(super) fn ask(
        &self,
        confirm: Confirm,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let session = self.sync.session();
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
            let (this, action) = (this.clone(), action.clone());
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
                        .child(Button::new("confirm-ok").label(ok).danger().on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                let _ = this.update(cx, |this, cx| {
                                    if this.sync.session() == session {
                                        this.confirmed(action.clone(), window, cx);
                                    }
                                });
                            },
                        )),
                )
        });
    }

    /// 一行的右键菜单。打开时才算要动哪些文件，不是每次画这一行时都算。
    pub(super) fn row_menu(
        &self,
        section: Section,
        key: String,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.weak_entity();
        move |menu, _, cx| {
            let targets = this.update(cx, |this, cx| this.pick_for_menu(section, &key, cx));
            match targets {
                Ok(Some((files, copied, session))) => {
                    fill_menu(menu, this.clone(), section, files, copied, session)
                }
                // 行已经不在了：空菜单不会弹出来
                _ => menu,
            }
        }
    }

    /// 右键点中一行：点在已选中的行上时整片保持不变，免得选了五个却只动到一个。
    /// 返回会动到的文件、要复制的路径、当前会话。
    fn pick_for_menu(
        &mut self,
        section: Section,
        key: &str,
        cx: &mut Context<Self>,
    ) -> Option<(Vec<String>, Vec<String>, u64)> {
        let keys = &self.sections[index(section)].keys;
        if !keys.iter().any(|k| k == key) {
            return None;
        }
        let next = selection::click(&self.selection, section, keys, key, Click::Context);
        self.last_click = None;
        self.select(next, cx);
        let files = self
            .loaded
            .as_ref()?
            .changes
            .selected_files(&self.selection);
        // 复制的是选中的行本身：选中文件夹就复制文件夹路径
        let copied = self.selection.rows.iter().map(|r| row_path(r).to_string());
        Some((files, copied.collect(), self.sync.session()))
    }
}

fn fill_menu(
    menu: PopupMenu,
    this: WeakEntity<LocalChanges>,
    section: Section,
    files: Vec<String>,
    copied: Vec<String>,
    session: u64,
) -> PopupMenu {
    let count = match files.len() {
        n if n > 1 => format!(" ({n})"),
        _ => String::new(),
    };
    let verb = match section {
        Section::Unstaged => "Stage",
        Section::Staged => "Unstage",
    };
    let copy = match copied.len() {
        n if n > 1 => format!("Copy paths ({n})"),
        _ => "Copy path".to_string(),
    };
    let files = Rc::new(files);
    let (this2, files2) = (this.clone(), files.clone());
    menu.item(
        PopupMenuItem::new(format!("{verb}{count}")).on_click(move |_, window, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.sync.session() == session {
                    this.act(section, files.to_vec(), window, cx);
                }
            });
        }),
    )
    .item(
        PopupMenuItem::new(format!("Discard changes{count}…（Del）"))
            .danger()
            .on_click(move |_, window, cx| {
                let _ = this2.update(cx, |this, cx| {
                    if this.sync.session() == session {
                        this.discard(section, &files2, window, cx);
                    }
                });
            }),
    )
    .separator()
    .item(PopupMenuItem::new(copy).on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(copied.join("\n")));
    }))
}
