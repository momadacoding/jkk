//! 注册、撤销 TortoiseSVN 的客户端钩子。写的是 TortoiseSVN 自己的设置，所以先列出每一条再写。

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::*;
use jkk_core::engine::svn_lock;
use jkk_core::engine::tsvn_hooks::{
    desired_entries, parse_hooks, plan_registration, registered_value, registration_roots,
    try_unregistered_value, without_ours, HookEntry,
};
use jkk_core::error::GitError;
use jkk_view::changes::confirm::Confirm;
use jkk_view::svn::hooks::{is_dev_build, judge, to_write, Hooked};

use crate::{ask, theme, JkkWindow, Notice};

/// TortoiseSVN 存钩子的地方。测试里换成假的：真的那份是开发机上正在用的设置。
mod store {
    #[cfg(not(test))]
    pub use jkk_core::engine::tsvn_hooks::{read_hooks_value as read, write_hooks_value as write};

    #[cfg(test)]
    pub use fake::{read, write};

    #[cfg(test)]
    pub mod fake {
        use std::cell::RefCell;

        use jkk_core::engine::tsvn_hooks::cas_write;
        use jkk_core::error::Result;

        thread_local!(static VALUE: RefCell<Option<String>> = const { RefCell::new(None) });

        #[allow(clippy::unnecessary_wraps)] // 和真的一样
        pub fn read() -> Result<Option<String>> {
            Ok(VALUE.with_borrow(Clone::clone))
        }

        pub fn put(new: Option<&str>) {
            VALUE.set(new.map(str::to_string));
        }

        pub fn write(expected: Option<&str>, new: Option<&str>) -> Result<()> {
            cas_write(expected, new, read, |v| {
                put(v);
                Ok(())
            })
        }
    }
}

#[cfg(test)]
pub use store::fake;

/// 框里要列的。
struct Plan {
    now: Hooked,
    /// 勾着「拦截」时要写的全部
    entries: Vec<HookEntry>,
    /// 别人占着的同类钩子
    conflicts: Vec<HookEntry>,
    exe: String,
}

struct Target {
    repo: String,
    exe: PathBuf,
    roots: Vec<String>,
}

fn target(repo: &str) -> Result<Target, GitError> {
    if !cfg!(windows) {
        let text = "TortoiseSVN 钩子只在 Windows 上可用";
        return Err(GitError::new("tsvn_hooks_unsupported", text));
    }
    // 钩子往 `.git` 目录里写记录，`.git` 是文件的工作区写不进去
    if !Path::new(repo).join(".git").is_dir() {
        return Err(GitError::new(
            "tsvn_hooks_no_git_dir",
            "这是一个 worktree，钩子写不进记录。请打开主工作区再注册",
        ));
    }
    let exe = std::env::current_exe()
        .map_err(|e| GitError::new("tsvn_hooks_failed", format!("找不到当前程序的路径：{e}")))?;
    // 登记着读工作副本：这时开始的更新会等它读完；正在更新就不读
    let _read = svn_lock::background_read(repo)?;
    Ok(Target {
        roots: registration_roots(repo)?,
        // TortoiseSVN 自己写进去的是反斜杠
        repo: repo.replace('/', "\\"),
        exe,
    })
}

fn there(exe: &str) -> bool {
    Path::new(exe).is_file()
}

fn state_of(t: &Target, value: &str) -> Hooked {
    judge(&parse_hooks(value), &t.roots, &t.exe, &t.repo, there)
}

/// 在后台线程调用：要问 svn 有哪些工作副本。
fn plan(repo: &str) -> Result<Plan, GitError> {
    let t = target(repo)?;
    let value = store::read()?.unwrap_or_default();
    let found = plan_registration(&parse_hooks(&value), &t.roots, &t.exe, &t.repo, true);
    Ok(Plan {
        now: state_of(&t, &value),
        entries: desired_entries(&t.roots, &t.exe, &t.repo, true),
        conflicts: found.conflicts,
        exe: t.exe.display().to_string(),
    })
}

/// TortoiseSVN 里有没有这个仓库的钩子。不看工作副本，读不出它们时也要能撤销。
fn listed_there(repo: &str) -> bool {
    let value = store::read().ok().flatten().unwrap_or_default();
    let all = parse_hooks(&value);
    without_ours(&all, &repo.replace('/', "\\")).len() < all.len()
}

fn register(repo: &str, block: bool) -> Result<Hooked, GitError> {
    let t = target(repo)?;
    if t.roots.is_empty() {
        return Err(GitError::new("tsvn_hooks_no_wc", NO_WC));
    }
    let old = store::read()?;
    let before = old.as_deref().unwrap_or_default();
    let new = registered_value(before, &t.roots, &t.exe, &t.repo, block)?;
    store::write(old.as_deref(), Some(&new))?;
    Ok(state_of(&t, &new))
}

fn unregister(repo: &str) -> Result<Hooked, GitError> {
    let repo = repo.replace('/', "\\");
    let Some(old) = store::read()? else {
        return Ok(Hooked::No);
    };
    let new = try_unregistered_value(&old, &repo)?;
    if new.as_deref() != Some(old.as_str()) {
        store::write(Some(&old), new.as_deref())?;
    }
    Ok(Hooked::No)
}

const NO_WC: &str = "没有找到要挂钩子的工作副本，请先检查白名单";

pub struct HooksDialog {
    owner: WeakEntity<JkkWindow>,
    repo: String,
    opened: u64,
    /// 还没读到时为 None
    plan: Option<Result<Plan, String>>,
    /// 设置里有这个仓库的钩子，能撤销
    listed: bool,
    block: bool,
    busy: bool,
    error: Option<String>,
}

impl JkkWindow {
    /// 读一次挂着没有，失效了顶部要提醒。
    pub fn read_hooks(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path() else { return };
        let opened = self.opened;
        let work = cx
            .background_executor()
            .spawn(async move { plan(&repo).map(|p| p.now) });
        cx.spawn(async move |this, cx| {
            // 读不出来不打扰：不挂钩子也能用
            let Ok(now) = work.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.opened == opened {
                    this.svn_state.hooks = Some(now);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn ask_hooks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path() else { return };
        if !self.may_ask("打开 TortoiseSVN 钩子", window, cx) {
            return;
        }
        let (owner, opened) = (cx.weak_entity(), self.opened);
        let view = cx.new(|cx| {
            let dialog = HooksDialog {
                owner,
                repo,
                opened,
                plan: None,
                listed: false,
                block: true,
                busy: false,
                error: None,
            };
            dialog.load(cx);
            dialog
        });
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .width(px(760.))
                .title("TortoiseSVN 钩子")
                .overlay_closable(false)
                // 在勾选框上按 Enter 不该关框
                .on_ok(|_, _, _| false)
                .child(view.clone())
        });
    }
}

impl HooksDialog {
    fn load(&self, cx: &mut Context<Self>) {
        let repo = self.repo.clone();
        let work = cx
            .background_executor()
            .spawn(async move { (plan(&repo), listed_there(&repo)) });
        cx.spawn(async move |this, cx| {
            let (plan, listed) = work.await;
            let plan = plan.map_err(|e| e.message);
            let _ = this.update(cx, |this, cx| {
                if let Ok(p) = &plan {
                    this.block = p.now.blocks();
                    // 在别处改过设置的，顶部那行也要跟着变
                    let (now, opened) = (p.now.clone(), this.opened);
                    let _ = this.owner.update(cx, |owner, cx| {
                        if owner.opened == opened {
                            owner.svn_state.hooks = Some(now);
                            cx.notify();
                        }
                    });
                }
                this.listed = listed;
                this.plan = Some(plan);
                cx.notify();
            });
        })
        .detach();
    }

    /// `block` 为 None 是撤销。框关掉了也照样做完，顶部会有结果。
    fn change(&mut self, block: Option<bool>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let repo = self.repo.clone();
        let (owner, opened) = (self.owner.clone(), self.opened);
        let dialog = cx.weak_entity();
        let work = cx.background_executor().spawn(async move {
            match block {
                Some(block) => register(&repo, block),
                None => unregister(&repo),
            }
        });
        window
            .spawn(cx, async move |cx| {
                let result = work.await;
                let _ = cx.update(|window, cx| {
                    let failed = result.as_ref().err().map(|e| e.message.clone());
                    let open = dialog.update(cx, |this, cx| {
                        this.busy = false;
                        this.error.clone_from(&failed);
                        cx.notify();
                    });
                    let _ = owner.update(cx, |owner, cx| {
                        if owner.opened != opened {
                            return;
                        }
                        cx.notify();
                        match (result, block) {
                            (Ok(now), _) => {
                                let text = if block.is_some() {
                                    "已注册 TortoiseSVN 钩子"
                                } else {
                                    "已撤销 TortoiseSVN 钩子"
                                };
                                owner.svn_state.hooks = Some(now);
                                owner.notice = Some(Notice::passing(text));
                            }
                            (Err(e), _) if open.is_err() => {
                                owner.notice = Some(Notice::error(e.message));
                            }
                            (Err(_), _) => {}
                        }
                    });
                    if open.is_ok() && failed.is_none() {
                        window.close_dialog(cx);
                    }
                });
            })
            .detach();
    }

    fn ask_unregister(&self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let ask = Confirm {
            title: "撤销 TortoiseSVN 钩子".to_string(),
            message:
                "从 TortoiseSVN 的设置里删掉 jkk 为这个仓库挂的钩子。你自己或管理员的钩子不受影响。"
                    .to_string(),
            warning: None,
            ok: "撤销",
        };
        ask::confirm(ask, false, window, cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| this.change(None, window, cx));
        });
    }
}

fn listed(entries: &[HookEntry]) -> impl Iterator<Item = Div> + '_ {
    entries.iter().map(|e| {
        div()
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .child(e.kind.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(theme::MID))
                            .child(e.wc_path.clone()),
                    ),
            )
            .child(
                div()
                    .font_family(theme::MONO_FONT)
                    .text_color(rgb(theme::MID))
                    .child(e.command.clone()),
            )
    })
}

impl Render for HooksDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let red = |text: String| div().text_color(rgb(theme::ERROR)).child(text);
        let warn = |text: String| div().text_color(rgb(theme::WARN)).child(text);
        let close = Button::new("hooks-close")
            .label("关闭")
            .on_click(|_, window, cx| window.close_dialog(cx));
        let buttons = div().flex().justify_end().gap(px(8.));
        let page = div().flex().flex_col().gap(px(10.));
        let remove = self.listed.then(|| {
            Button::new("hooks-remove")
                .label("撤销…")
                .disabled(self.busy)
                .on_click(cx.listener(|this, _, window, cx| this.ask_unregister(window, cx)))
        });
        let plan = match &self.plan {
            None => return page.child("读取中…").child(buttons.child(close)),
            Some(Err(why)) => {
                return page
                    .child(red(why.clone()))
                    .children(self.error.clone().map(red))
                    .child(buttons.child(close).children(remove))
            }
            Some(Ok(plan)) => plan,
        };
        let entries = to_write(&plan.entries, self.block);
        let conflicts = to_write(&plan.conflicts, self.block);
        let stuck = entries.is_empty() || !conflicts.is_empty();
        let registered = plan.now != Hooked::No;
        let now = if self.listed && !registered {
            "TortoiseSVN 里登记着，但没有找到对应的工作副本".to_string()
        } else {
            plan.now.label()
        };
        let room = (f32::from(window.viewport_size().height) - 460.).clamp(80., 360.);
        let elsewhere = match &plan.now {
            Hooked::Elsewhere { exe, .. } => Some(format!(
                "现在的钩子指向 {exe}，那份 jkk 照常能用。在这里重新注册会改成指向这一份，那一份就会提示钩子失效。这一份跟进时只认指向自己的钩子。"
            )),
            _ => None,
        };
        let dev = is_dev_build(&plan.exe).then(|| {
            format!(
                "这是开发构建（{}）。删掉它所在的目录之后，TortoiseSVN 提交会报钩子错误，删之前先回来撤销。",
                plan.exe
            )
        });
        let list = div()
            .id("hooks-list")
            .max_h(px(room))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(6.));
        let list = if conflicts.is_empty() {
            list.children(listed(&entries))
        } else {
            list.child(red(
                "这些路径上已经有同类型的钩子，jkk 不覆盖。先在 TortoiseSVN 的设置里处理：".into(),
            ))
            .children(listed(&conflicts))
        };
        page.child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child(format!("当前状态：{now}")),
        )
        .child("注册后，TortoiseSVN 提交和更新时会通知 jkk，跟进时按真实发生的提交判断，不用猜。")
        .children(elsewhere.map(warn))
        .children(dev.map(warn))
        .child(
            Checkbox::new("hooks-block")
                .label("提交前拦截本地补丁：要提交的文件里带着「仅本地」的改动时，不让 TortoiseSVN 提交")
                .checked(self.block)
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    this.block = *on;
                    cx.notify();
                })),
        )
        .children(entries.is_empty().then(|| red(NO_WC.to_string())))
        .children((!entries.is_empty() && conflicts.is_empty()).then(|| {
            div()
                .font_weight(FontWeight::MEDIUM)
                .child(format!("会写进 TortoiseSVN 设置的 {} 条：", entries.len()))
        }))
        .child(list)
        .child(
            div()
                .text_color(rgb(theme::MID))
                .child("动手前先关掉 TortoiseSVN 的设置窗口，不然在那边点确定会把这里写的盖掉。"),
        )
        .children(self.error.clone().map(red))
        .child(
            buttons
                .child(close)
                .children(remove)
                .child(
                    Button::new("hooks-ok")
                        .label(if registered { "重新注册" } else { "注册" })
                        .primary()
                        .disabled(self.busy || stuck)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.change(Some(this.block), window, cx);
                        })),
                ),
        )
    }
}
