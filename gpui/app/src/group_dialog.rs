//! 按组提交的框：左边选组，右边先是检查结果，再是提交、文件，下面写说明。
//! 对应 Tauri 版 `GroupCommitDialog`。
//!
//! 怎么分组、怎么说由 `jkk_view::svn::group_commit` 决定。提交和「先跟进」交给窗口去跑
//! （`svn_flow`），和别的操作排队；做完窗口再告诉这个框。

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::svn_config::set_luajit;
use jkk_core::engine::svn_group_commit::{
    group_candidates, preview_group_commit, GroupCandidate, GroupCommitPreview,
};
use jkk_view::svn::group_commit::{self as rules, CommitGroup};

use crate::svn_flow::SvnOp;
use crate::{theme, JkkWindow};

/// 每条拦住的原因先列几个文件：几条各带上百个时，不折的话后面的要滚很久才看得到。
const FILES_SHOWN: usize = 8;
/// 再长的清单也只画这么多行，不然每次重画都卡。
const MAX_LINES: usize = 200;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Busy {
    Commit,
    Follow,
}

/// 「设置 LuaJIT」展开着的那一行。
struct LuajitEdit {
    path: Entity<InputState>,
    saving: bool,
    error: Option<String>,
    /// 存好之后引擎认出的版本
    version: Option<String>,
}

pub struct GroupDialog {
    repo: String,
    owner: WeakEntity<JkkWindow>,
    /// 打开时窗口里的是哪一次打开的仓库
    opened: u64,
    window: AnyWindowHandle,
    dialog: Option<DialogId>,
    /// 从某个提交的右键菜单来的，先选它那一组
    wanted: Option<String>,
    candidates: Option<Vec<GroupCandidate>>,
    /// 读不出候选的原因
    unreadable: Option<String>,
    group: Option<String>,
    /// 去掉了勾的提交
    excluded: HashSet<String>,
    preview: Option<GroupCommitPreview>,
    preview_error: Option<String>,
    /// 正在读候选或检查。换成新的，旧的结果就不会送到
    /// 正在重读候选。和检查分开放：这时改勾选不能把它冲掉，不然一直停在旧的提交号上
    reading: Option<Task<()>>,
    checking: Option<Task<()>>,
    message: Entity<TextareaState>,
    /// 上一次替用户填的说明。框里的和它不一样，就是用户改过
    filled: String,
    acknowledged: bool,
    expanded: HashSet<usize>,
    hints_open: bool,
    luajit: Option<LuajitEdit>,
    busy: Option<Busy>,
    error: Option<String>,
}

/// 打开之前要先问过 merge driver：检查就会用到它。
pub fn open(
    repo: String,
    opened: u64,
    group: Option<String>,
    window: &mut Window,
    cx: &mut Context<JkkWindow>,
) -> WeakEntity<GroupDialog> {
    let owner = cx.weak_entity();
    let view = cx.new(|cx| {
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(4)
                .placeholder("Ctrl+Enter 提交")
        });
        cx.subscribe_in(
            &message,
            window,
            |this: &mut GroupDialog, _, event, _, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter {
                    secondary: true, ..
                } if !this.message.read(cx).is_composing() => this.commit(cx),
                _ => {}
            },
        )
        .detach();
        GroupDialog {
            repo,
            owner,
            opened,
            window: window.window_handle(),
            dialog: None,
            wanted: group,
            candidates: None,
            unreadable: None,
            group: None,
            excluded: HashSet::new(),
            preview: None,
            preview_error: None,
            reading: None,
            checking: None,
            message,
            filled: String::new(),
            acknowledged: false,
            expanded: HashSet::new(),
            hints_open: false,
            luajit: None,
            busy: None,
            error: None,
        }
    });
    view.update(cx, |this, cx| this.reload(cx));
    let shown = view.clone();
    let id = window.open_dialog(cx, move |dialog, _, _| {
        let busy = view.clone();
        dialog
            .width(px(900.))
            .title("按组提交到 SVN")
            .overlay_closable(false)
            .close_button(false)
            // 在勾选框上按 Enter 不该关框，也不该提交
            .on_ok(|_, _, _| false)
            // 提交可能已经发出去了，关掉只会让人以为取消了
            .on_cancel(move |_, _, cx| busy.read(cx).busy != Some(Busy::Commit))
            .child(view.clone())
    });
    shown.update(cx, |this, _| this.dialog = Some(id));
    shown.downgrade()
}

impl GroupDialog {
    pub fn close(&self, window: &mut Window, cx: &mut App) {
        if let Some(id) = self.dialog {
            window.close_dialog_by_id(id, cx);
        }
    }

    /// 分支或磁盘变过了：候选和检查都重来。`error`：刚才没做成的原因。
    pub fn again(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.busy = None;
        self.error = error;
        self.reload(cx);
    }

    /// 别的操作刚结束：因为它没能检查的，再查一次。
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        let failed = self.preview_error.is_some() || self.unreadable.is_some();
        if failed && self.busy.is_none() {
            self.reload(cx);
        }
    }

    fn groups(&self) -> Vec<CommitGroup> {
        rules::build_groups(self.candidates.as_deref().unwrap_or_default())
    }

    fn current(&self) -> Option<CommitGroup> {
        let name = self.group.as_ref()?;
        self.groups().into_iter().find(|g| g.name == *name)
    }

    fn picked(&self, group: &CommitGroup) -> Vec<String> {
        let kept = group.commits.iter();
        kept.filter(|c| !self.excluded.contains(&c.oid))
            .map(|c| c.oid.clone())
            .collect()
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.forget_check();
        self.checking = None;
        cx.notify();
        let repo = self.repo.clone();
        let work = cx
            .background_executor()
            .spawn(async move { group_candidates(&repo) });
        let handle = self.window;
        self.reading = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = handle.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| match result {
                    Ok(now) => this.took(now, window, cx),
                    Err(e) => {
                        this.unreadable = Some(e.message);
                        this.reading = None;
                        cx.notify();
                    }
                })
            });
        }));
    }

    fn took(&mut self, now: Vec<GroupCandidate>, window: &mut Window, cx: &mut Context<Self>) {
        self.reading = None;
        let before = self.candidates.take().unwrap_or_default();
        self.excluded = rules::carry_excluded(&before, &self.excluded, &now);
        self.candidates = Some(now);
        self.unreadable = None;
        let groups = self.groups();
        let there = |name: &String| groups.iter().any(|g| g.name == *name);
        // 要的那一组没了时让用户自己选。替他换成别的组，下一次点提交就交错了
        let wanted = self.group.take().or_else(|| self.wanted.take());
        match wanted {
            Some(name) if there(&name) => self.group = Some(name),
            Some(gone) => {
                let gone = rules::group_label(&gone);
                let gone = format!("当前分支上「{gone}」没有能提交的提交了");
                self.error = Some(match self.error.take() {
                    Some(e) => format!("{e}\n{gone}"),
                    None => gone,
                });
            }
            None => self.group = groups.first().map(|g| g.name.clone()),
        }
        self.check(window, cx);
    }

    fn forget_check(&mut self) {
        self.preview = None;
        self.preview_error = None;
        self.acknowledged = false;
        self.expanded.clear();
        if let Some(edit) = &mut self.luajit {
            edit.error = None;
        }
    }

    /// 选的变了：说明跟着变，重新检查。只认最后一次。
    fn check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.forget_check();
        self.checking = None;
        cx.notify();
        let Some(group) = self.current() else { return };
        let picked = self.picked(&group);
        let chosen: Vec<&GroupCandidate> = group
            .commits
            .iter()
            .filter(|c| picked.contains(&c.oid))
            .collect();
        let text = rules::default_message(&group.name, &chosen);
        if *self.message.read(cx).value() == *self.filled && text != self.filled {
            self.message
                .update(cx, |s, cx| s.set_value(text.clone(), window, cx));
            self.filled = text;
        }
        // 正在重读：手上的提交号可能已经旧了，读完会再来一次
        if picked.is_empty() || self.reading.is_some() {
            return;
        }
        let repo = self.repo.clone();
        let work = cx
            .background_executor()
            .spawn(async move { preview_group_commit(&repo, &picked) });
        self.checking = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.checking = None;
                match result {
                    Ok(p) => this.preview = Some(p),
                    Err(e) => this.preview_error = Some(e.message),
                }
                cx.notify();
            });
        }));
    }

    fn choose(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.group.as_ref() == Some(&name) {
            return;
        }
        self.group = Some(name);
        self.excluded.clear();
        self.error = None;
        // 说明是给上一组写的，换掉
        self.filled = self.message.read(cx).value().to_string();
        self.check(window, cx);
    }

    fn toggle(&mut self, oid: &str, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if on {
            self.excluded.remove(oid);
        } else {
            self.excluded.insert(oid.to_string());
        }
        self.error = None;
        self.check(window, cx);
    }

    /// 还不能提交的原因。
    fn blocked(&self, cx: &App) -> Option<String> {
        let picked = self.current().map_or(0, |g| self.picked(&g).len());
        rules::blocked(
            self.preview.as_ref(),
            picked,
            &self.message.read(cx).value(),
            self.acknowledged,
        )
        // 检查本身失败时没有结果，不能一直说「正在检查」
        .map(|why| match &self.preview_error {
            Some(_) if picked > 0 => "没能检查，不能提交".to_string(),
            _ => why,
        })
    }

    pub fn commit(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.blocked(cx).is_some() {
            return;
        }
        let (Some(group), Some(preview)) = (self.current(), &self.preview) else {
            return;
        };
        let message = self.message.read(cx).value().to_string();
        let expect = rules::expect(self.picked(&group), preview, message, self.acknowledged);
        self.hand_over(Busy::Commit, SvnOp::GroupCommit(Box::new(expect)), cx);
    }

    fn hand_over(&mut self, busy: Busy, op: SvnOp, cx: &mut Context<Self>) {
        let opened = self.opened;
        let started = self
            .owner
            .update(cx, |owner, cx| owner.start_for_group(opened, op, cx));
        match started {
            Ok(Ok(())) => {
                self.busy = Some(busy);
                self.error = None;
            }
            Ok(Err(why)) => self.error = Some(why),
            Err(_) => self.error = Some("这个仓库已经关掉了".to_string()),
        }
        cx.notify();
    }

    fn open_luajit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if self.luajit.take().is_some() {
            return;
        }
        let current = self.preview.as_ref().and_then(|p| p.luajit.clone());
        let path =
            cx.new(|cx| InputState::new(window, cx).placeholder("luajit 可执行文件的完整路径"));
        path.update(cx, |s, cx| {
            s.set_value(current.unwrap_or_default(), window, cx)
        });
        cx.subscribe(&path, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        self.luajit = Some(LuajitEdit {
            path,
            saving: false,
            error: None,
            version: None,
        });
    }

    fn pick_luajit(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 LuaJIT 可执行文件".into()),
        });
        let handle = self.window;
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.first().map(|p| p.display().to_string()) else {
                return;
            };
            let _ = handle.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| {
                    if let Some(edit) = &this.luajit {
                        edit.path.update(cx, |s, cx| s.set_value(path, window, cx));
                    }
                })
            });
        })
        .detach();
    }

    /// 空的就是清除。
    fn save_luajit(&mut self, value: String, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.luajit else { return };
        if edit.saving {
            return;
        }
        (edit.saving, edit.error, edit.version) = (true, None, None);
        cx.notify();
        let repo = self.repo.clone();
        let work = cx
            .background_executor()
            .spawn(async move { set_luajit(&repo, &value) });
        let handle = self.window;
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = handle.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| {
                    cx.notify();
                    let saved = result.is_ok();
                    if saved {
                        // 等的时候可能换了组：检查的是现在选着的
                        this.check(window, cx);
                    }
                    let Some(edit) = &mut this.luajit else { return };
                    edit.saving = false;
                    match result {
                        Ok(version) => {
                            if version.is_none() {
                                edit.path.update(cx, |s, cx| s.set_value("", window, cx));
                            }
                            edit.version = version;
                        }
                        Err(e) => edit.error = Some(e.message),
                    }
                })
            });
        })
        .detach();
    }

    fn group_list(&self, cx: &mut Context<Self>) -> Div {
        let off = self.busy.is_some();
        div()
            .flex_none()
            .w(px(200.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(self.groups().into_iter().enumerate().map(|(ix, g)| {
                let on = self.group.as_ref() == Some(&g.name);
                let local = g.left_out.iter().filter(|c| c.local_only).count();
                let name = g.name.clone();
                div()
                    .id(("group", ix))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .when(on, |d| d.bg(rgba(theme::SELECTED_BG)))
                    .when(!on && !off, |d| {
                        d.cursor_pointer().hover(|s| s.bg(rgba(theme::HOVER_BG)))
                    })
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(rules::group_label(&g.name).to_string()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(theme::MID))
                                    .child(g.commits.len().to_string()),
                            ),
                    )
                    .children((local > 0).then(|| dim(format!("另有仅本地 {local}"))))
                    .test_support()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose(name.clone(), window, cx);
                    }))
            }))
    }

    fn checks(&self, cx: &mut Context<Self>) -> Div {
        let body = div().flex().flex_col().gap(px(6.));
        let Some(p) = &self.preview else {
            let waiting = self.checking.is_some() || self.reading.is_some();
            return body.children(waiting.then(|| dim("正在检查…"))).children(
                self.preview_error.clone().map(|why| {
                    let again = link("group-recheck", "重新检查");
                    let again = again.on_click(cx.listener(|this, _, _, cx| this.retry(cx)));
                    boxed().child(bad(why)).child(again)
                }),
            );
        };
        let off = self.busy.is_some();
        let body = if p.blockers.is_empty() {
            body.child(good("✓ 文本依赖：没有冲突"))
        } else {
            body.children(p.blockers.iter().enumerate().map(|(ix, b)| {
                let r = rules::describe_blocker(b);
                let shown = if self.expanded.contains(&ix) {
                    MAX_LINES
                } else {
                    FILES_SHOWN
                };
                let hidden = r.lines.len().saturating_sub(shown);
                let more = (hidden > 0 && shown == FILES_SHOWN).then(|| {
                    link(("group-more", ix), format!("展开其余 {hidden} 个")).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.expanded.insert(ix);
                            cx.notify();
                        },
                    ))
                });
                boxed()
                    .child(bad(r.text))
                    // 出口紧跟原因，清单再长也不用滚
                    .children(r.follow.then(|| {
                        let label = if self.busy == Some(Busy::Follow) {
                            "正在跟进…"
                        } else {
                            "先跟进"
                        };
                        div().flex().child(
                            Button::new("group-follow")
                                .small()
                                .label(label)
                                .disabled(off)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hand_over(Busy::Follow, SvnOp::Follow, cx);
                                })),
                        )
                    }))
                    .child(file_lines(&r.lines, shown))
                    .children(more)
            }))
        };
        let body = body.children(rules::syntax_ok(p).map(good));
        let body = body.when(!p.warnings.is_empty(), |d| {
            let lines: Vec<String> = p.warnings.iter().map(rules::describe_dependency).collect();
            d.child(
                boxed()
                    .child(div().text_color(rgb(theme::WARN)).child(format!(
                        "⚠ {}（{}）",
                        rules::DEPENDENCY_TITLE,
                        lines.len()
                    )))
                    .child(file_lines(&lines, MAX_LINES))
                    .child(
                        Checkbox::new("group-ack")
                            .label(rules::ACK_LABEL)
                            .checked(self.acknowledged)
                            .disabled(off)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.acknowledged = *on;
                                cx.notify();
                            })),
                    ),
            )
        });
        let body = body.when(!p.hints.is_empty(), |d| {
            let mark = if self.hints_open { "▾" } else { "▸" };
            let label = format!("{mark} 另有 {} 处同名，多半无关", p.hints.len());
            let toggle = link("group-hints", label).on_click(cx.listener(|this, _, _, cx| {
                this.hints_open = !this.hints_open;
                cx.notify();
            }));
            let lines: Vec<String> = p.hints.iter().map(rules::describe_hint).collect();
            d.child(toggle)
                .children(self.hints_open.then(|| file_lines(&lines, MAX_LINES)))
        });
        body.children(p.unchecked.iter().map(|u| {
            div()
                .child(dim(format!("没有检查：{}", u.reason)))
                .child(file_lines(&u.files, MAX_LINES))
        }))
        .children(self.luajit_setting(p, cx))
    }

    fn luajit_setting(&self, p: &GroupCommitPreview, cx: &mut Context<Self>) -> Option<Div> {
        if p.syntax_tool == "notNeeded" && p.luajit.is_none() {
            return None;
        }
        let (text, label) = match &p.luajit {
            Some(path) => (format!("语法用 LuaJIT 查（{path}）"), "更改 LuaJIT…"),
            None => ("语法用 tree-sitter 查".to_string(), "设置 LuaJIT…"),
        };
        let line = div().flex().flex_wrap().gap(px(8.)).child(dim(text)).child(
            link("group-luajit", label)
                .on_click(cx.listener(|this, _, window, cx| this.open_luajit(window, cx))),
        );
        let edit = self.luajit.as_ref().map(|edit| {
            let off = self.busy.is_some() || edit.saving;
            let path = edit.path.read(cx).value().to_string();
            let save = if edit.saving { "正在检查…" } else { "保存" };
            boxed()
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&edit.path).small().disabled(off)),
                        )
                        .child(
                            Button::new("luajit-pick")
                                .small()
                                .label("选择…")
                                .disabled(off)
                                .on_click(cx.listener(|this, _, _, cx| this.pick_luajit(cx))),
                        )
                        .child(
                            Button::new("luajit-save")
                                .small()
                                .label(save)
                                .disabled(off || path.trim().is_empty())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.save_luajit(path.clone(), cx);
                                })),
                        )
                        .children(p.luajit.is_some().then(|| {
                            Button::new("luajit-clear")
                                .small()
                                .label("清除")
                                .disabled(off)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_luajit(String::new(), cx);
                                }))
                        })),
                )
                .children(edit.version.clone().map(good))
                .children(edit.error.clone().map(bad))
                .child(dim("只在项目运行在 LuaJIT 上时设置：jkk 不会自己用 PATH 上的 luajit，Lua 5.3 起的写法会被它判成错误。"))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(line)
                .children(edit),
        )
    }

    fn commits(&self, group: &CommitGroup, cx: &mut Context<Self>) -> Div {
        let off = self.busy.is_some();
        let ticks = group.commits.iter().enumerate().map(|(ix, c)| {
            let oid = c.oid.clone();
            Checkbox::new(("group-commit", ix))
                .label(described(c))
                .checked(!self.excluded.contains(&c.oid))
                .disabled(off)
                .on_click(cx.listener(move |this, on: &bool, window, cx| {
                    this.toggle(&oid, *on, window, cx);
                }))
        });
        let left_out = group.left_out.iter().map(|c| {
            div().pl(px(24.)).child(dim(format!(
                "{}（{}）",
                described(c),
                rules::why_left_out(c)
            )))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .children(ticks)
            .children(left_out)
    }

    fn files(&self) -> Div {
        let files = self.preview.iter().flat_map(|p| &p.files);
        let lines: Vec<String> = files.map(|f| format!("{}  {}", f.status, f.path)).collect();
        file_lines(&lines, MAX_LINES)
    }
}

/// 测试看的：框里现在是什么样。
#[cfg(test)]
pub struct Shown {
    pub group: String,
    pub message: String,
    pub blocked: Option<String>,
    pub error: Option<String>,
}

#[cfg(test)]
impl GroupDialog {
    pub fn shown(&self, cx: &App) -> Shown {
        Shown {
            group: self.group.clone().unwrap_or_default(),
            message: self.message.read(cx).value().to_string(),
            blocked: self.blocked(cx),
            error: self.error.clone(),
        }
    }

    /// 停在提交发出去、还没有结果的那几秒。
    pub fn pretend_committing(&mut self, on: bool, cx: &mut Context<Self>) {
        self.busy = on.then_some(Busy::Commit);
        cx.notify();
    }

    pub fn toggle_nth(&mut self, nth: usize, window: &mut Window, cx: &mut Context<Self>) {
        let oid = self.current().unwrap().commits[nth].oid.clone();
        self.toggle(&oid, false, window, cx);
    }

    pub fn knows(&self, oid: &str) -> bool {
        self.candidates.iter().flatten().any(|c| c.oid == oid)
    }

    pub fn focus_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.message.update(cx, |s, cx| s.focus(window, cx));
    }

    /// 用户自己写的说明。
    pub fn write(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.message
            .update(cx, |s, cx| s.set_value(text, window, cx));
    }
}

fn described(c: &GroupCandidate) -> String {
    let short = rules::short_oid(&c.oid);
    format!("{short}  {}", rules::strip_group(&c.summary))
}

fn dim(text: impl Into<SharedString>) -> Div {
    div().text_color(rgb(theme::META)).child(text.into())
}

fn good(text: impl Into<SharedString>) -> Div {
    div().text_color(rgb(theme::ADDED)).child(text.into())
}

fn bad(text: impl Into<SharedString>) -> Div {
    div().text_color(rgb(theme::ERROR)).child(text.into())
}

fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .mt(px(6.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

fn boxed() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(theme::BORDER))
}

fn link(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
) -> impl StatefulInteractiveElement + IntoElement {
    div()
        .id(id)
        .flex_none()
        .text_color(rgb(theme::ACCENT))
        .cursor_pointer()
        .hover(|s| s.text_color(rgb(theme::ACCENT_HOVER)))
        .child(text.into())
        .test_support()
}

fn file_lines(lines: &[String], shown: usize) -> Div {
    let cut = lines.len().saturating_sub(MAX_LINES);
    div()
        .flex()
        .flex_col()
        .font_family(theme::MONO_FONT)
        .text_size(px(12.))
        .text_color(rgb(theme::MID))
        .children(lines.iter().take(shown).cloned())
        .children((shown == MAX_LINES && cut > 0).then(|| dim(format!("…还有 {cut} 个"))))
}

impl Render for GroupDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let group = self.current();
        let reason = self.blocked(cx);
        let ready = group.is_some() && reason.is_none() && self.busy.is_none();
        // 留出标题、说明、按钮和窗口边上的空
        let tall = (window.viewport_size().height - px(430.)).clamp(px(140.), px(460.));
        let status = match self.busy {
            Some(Busy::Commit) => Some("正在提交，成了接着跟进…"),
            Some(Busy::Follow) => Some("正在跟进…"),
            None if self.candidates.is_none() && self.unreadable.is_none() => {
                Some("正在读取本地提交…")
            }
            None => None,
        };
        let read = self.candidates.is_some() && self.unreadable.is_none();
        let empty = read && self.groups().is_empty();
        let choose = read && !empty && group.is_none();
        let none = self.groups().is_empty();
        let body = (!none).then(|| {
            let Some(g) = group.as_ref() else {
                return self.group_list(cx).into_any_element();
            };
            let files = self.preview.as_ref().map_or(0, |p| p.files.len());
            // 检查排在最前：能不能提交、为什么不能，是先要知道的
            let detail = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(heading("检查").mt_0())
                .child(self.checks(cx))
                .child(heading(format!(
                    "{} · {} 个提交",
                    rules::group_label(&g.name),
                    g.commits.len()
                )))
                .child(self.commits(g, cx))
                .when(files > 0, |d| {
                    d.child(heading(format!("要提交的文件 {files}")))
                        .child(self.files())
                });
            div()
                .flex()
                .gap(px(14.))
                .child(
                    div()
                        .id("group-list")
                        .flex_none()
                        .h(tall)
                        .overflow_y_scroll()
                        .child(self.group_list(cx)),
                )
                .child(
                    div()
                        .id("group-detail")
                        .flex_1()
                        .min_w_0()
                        .h(tall)
                        .overflow_y_scroll()
                        .child(detail),
                )
                .into_any_element()
        });
        // 说明不跟着上面滚：它和提交按钮是一对
        let compose = group.is_some().then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(heading("提交说明"))
                .child(Textarea::new(&self.message).disabled(self.busy.is_some()))
                .child(dim("提交那几秒先别让 agent、IDE 或热重载碰这些文件。"))
        });
        let label = if self.busy == Some(Busy::Commit) {
            "正在提交…"
        } else {
            "提交到 SVN"
        };
        let shown_reason = reason.filter(|_| group.is_some() && self.busy.is_none());
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .text_size(px(13.))
            .child(dim(
                "只把选中这一组改到的内容提交到 SVN；同一个文件里别的组的改动留在磁盘和分支上。",
            ))
            .children(self.unreadable.clone().map(bad))
            .children(empty.then(|| {
                dim("没有可以提交的本地提交：比基线新的提交都是仅本地或 merge 提交，或者一个都没有。")
            }))
            .children(choose.then(|| dim("选一组：")))
            .children(body)
            .children(compose)
            .children(self.error.clone().map(|e| {
                div()
                    .id("group-error")
                    .max_h(px(110.))
                    .overflow_y_scroll()
                    .child(bad(e))
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    // 和按钮同一行：另起一行会在点下去的那一刻把按钮推走
                    .children(status.map(dim))
                    .children(shown_reason.map(dim))
                    .child(
                        Button::new("group-cancel")
                            .label("取消")
                            .disabled(self.busy == Some(Busy::Commit))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .children(group.is_some().then(|| {
                        Button::new("group-ok")
                            .label(label)
                            .primary()
                            .disabled(!ready)
                            .on_click(cx.listener(|this, _, _, cx| this.commit(cx)))
                    })),
            )
    }
}
