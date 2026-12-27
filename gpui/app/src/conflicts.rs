//! 冲突文件怎么解决：右侧顶部的说明与按钮、右键菜单里的对应项、打开外部合并工具。
//!
//! 工具退出后不替用户暂存：回来看过结果再 Stage。退出码只用来报故障。

use std::future::poll_fn;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::conflicts::{
    read_conflicts, resolve_delete_modify, resolve_take_side, ConflictInfo, Side,
};
use jkk_core::engine::external_launch::{exit_event, ExternalToolExited};
use jkk_core::engine::external_merge::open_external_merge;
use jkk_core::engine::external_tools_config::{self, ExternalToolsConfig};
use jkk_core::engine::repo;
use jkk_core::error::GitError;
use jkk_view::changes::conflict::{
    can_merge, confirm_delete, confirm_take, conflict_view, side_label, ConflictAction,
    ConflictView,
};
use jkk_view::changes::merge_tool::{exit_problem, merge_tools};
use jkk_view::changes::selection::{self, is_dir_row, row_path, Click, Section};
use jkk_view::changes::sync::same_repo;

use super::file_actions::Action;
use super::{index, LocalChanges};
use crate::{prefs_file, theme};

/// 整个文件的解决办法，做完立即暂存。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Resolution {
    Keep,
    Delete,
    /// `overwrite`：框里问过了，可以盖掉工作区里和 HEAD 不同的那一份
    Take {
        side: Side,
        overwrite: bool,
    },
}

impl Resolution {
    /// 在后台线程调用。引擎会重新核对这个文件还是不是这种冲突。
    pub(super) fn run(self, repo: &str, file: &str) -> Result<(), GitError> {
        match self {
            Resolution::Keep => resolve_delete_modify(repo, file, true),
            Resolution::Delete => resolve_delete_modify(repo, file, false),
            Resolution::Take { side, overwrite } => {
                resolve_take_side(repo, file, side, overwrite).map_err(|e| {
                    if e.code != "take_side_overwrite" {
                        return e;
                    }
                    // 列表还是旧的，没来得及问。重读之后再点就会问
                    GitError::new(
                        &e.code,
                        format!("{file} 刚刚又变了，和 HEAD 那一版不同，什么都没做。请再点一次"),
                    )
                })
            }
        }
    }
}

/// 弹框里问的是哪一次冲突：操作、三个版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Asked {
    pub state: &'static str,
    pub info: ConflictInfo,
}

impl Asked {
    /// 框开着时，这次操作可能已经放弃、换成了另一次：「合并进来的版本」就不是框里那一版了。
    pub(super) fn check(&self, repo: &str) -> Result<(), GitError> {
        let same = repo::state(repo)? == self.state && read_conflicts(repo)?.contains(&self.info);
        if same {
            return Ok(());
        }
        Err(GitError::new(
            "conflict_changed",
            format!("{} 刚刚又变了，什么都没做。请再点一次", self.info.path),
        ))
    }
}

/// 正开着的外部合并工具。
pub(super) struct OpenTool {
    repo: String,
    file: String,
    label: String,
}

/// 菜单里和按钮上的一个选择。
#[derive(Debug, Clone)]
pub(super) enum Pick {
    Do(ConflictAction),
    /// 用指定的工具合并，值是工具的 id
    MergeWith(String),
}

/// 读合并工具的配置。没有这个文件时引擎会写一份默认的，同正式版。
pub(super) fn read_tools() -> Result<ExternalToolsConfig, String> {
    let path = prefs_file::external_tools().ok_or("找不到配置目录")?;
    external_tools_config::load_from(&path).map_err(|e| e.message)
}

/// 工具退出时，它的线程把结果放进来，叫醒界面。
#[derive(Default)]
struct Exit(Mutex<(Option<ExternalToolExited>, Option<Waker>)>);

impl Exit {
    fn put(&self, exit: ExternalToolExited) {
        let waker = {
            let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            slot.0 = Some(exit);
            slot.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    async fn wait(&self) -> ExternalToolExited {
        poll_fn(|cx| {
            let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            match slot.0.take() {
                Some(exit) => Poll::Ready(exit),
                None => {
                    slot.1 = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}

impl LocalChanges {
    fn is_conflicted(&self, file: &str) -> bool {
        self.loaded.as_ref().is_some_and(|l| {
            l.status
                .unstaged
                .iter()
                .any(|f| f.path == file && f.status == "conflicted")
        })
    }

    fn conflict_info(&self, file: &str) -> Option<&ConflictInfo> {
        let conflicts = self.loaded.as_ref()?.conflicts.as_ref()?;
        conflicts.iter().find(|c| c.path == file)
    }

    fn tools(&self) -> Option<&ExternalToolsConfig> {
        self.loaded.as_ref()?.tools.as_ref()?.as_ref().ok()
    }

    /// 这个文件按规则该用的合并工具：（id，名字）。
    fn merge_tool(&self, file: &str) -> Option<(String, String)> {
        let tool = merge_tools(self.tools()?, file).0?;
        Some((tool.id.clone(), tool.label.clone()))
    }

    /// 这个文件有冲突时该说什么；没有冲突时返回 None。
    pub(super) fn conflict_of(&self, file: &str) -> Option<ConflictView> {
        if !self.is_conflicted(file) {
            return None;
        }
        let info = self.conflict_info(file);
        Some(conflict_view(info, self.merge_tool(file).is_some()))
    }

    fn open_tool(&self, file: &str) -> Option<&OpenTool> {
        let repo = self.sync.repo()?;
        self.open_tools
            .iter()
            .find(|t| t.file == file && same_repo(&t.repo, repo))
    }

    /// 当前仓库里还开在合并工具里的文件。
    pub fn open_in_tools(&self) -> Vec<String> {
        let Some(repo) = self.sync.repo() else {
            return Vec::new();
        };
        let open = self.open_tools.iter().filter(|t| same_repo(&t.repo, repo));
        open.map(|t| t.file.clone()).collect()
    }

    /// 停在哪个操作中间，还有几个冲突。没读回来时为 None。
    pub fn operation(&self) -> Option<(&'static str, usize)> {
        let loaded = self.loaded.as_ref()?;
        Some((loaded.state, loaded.facts().conflicts))
    }

    /// 选中第一个冲突文件，收起的目录展开。
    pub fn open_first_conflict(&mut self, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else { return };
        let all = loaded
            .changes
            .section(Section::Unstaged)
            .visible_rows(&|_| true);
        let Some(key) = all
            .into_iter()
            .find(|key| !is_dir_row(key) && self.is_conflicted(row_path(key)))
        else {
            return;
        };
        let view = &mut self.sections[index(Section::Unstaged)];
        view.collapsed
            .retain(|dir| !key.starts_with(&format!("{dir}/")));
        self.rebuild_rows();
        let view = &self.sections[index(Section::Unstaged)];
        if let Some(ix) = view.keys.iter().position(|k| *k == key) {
            view.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
        let next = selection::click(
            &self.selection,
            Section::Unstaged,
            &view.keys,
            &key,
            Click::Plain,
        );
        self.select(next, cx);
        cx.notify();
    }

    /// 按钮和菜单的唯一出口。
    pub(super) fn resolve(
        &mut self,
        pick: Pick,
        file: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action = match pick {
            Pick::MergeWith(id) => return self.open_merge(id, file, cx),
            Pick::Do(ConflictAction::OpenMerge) => {
                if let Some((id, _)) = self.merge_tool(&file) {
                    self.open_merge(id, file, cx);
                }
                return;
            }
            Pick::Do(ConflictAction::Stage) => {
                return self.act(Section::Unstaged, vec![file], window, cx);
            }
            Pick::Do(action) => action,
        };
        if self.too_busy(Section::Unstaged, cx) {
            return;
        }
        let (confirm, how) = match action {
            ConflictAction::Delete => (Some(confirm_delete(&file)), Resolution::Delete),
            ConflictAction::Take(side) => {
                let (Some(info), Some(loaded)) = (self.conflict_info(&file), &self.loaded) else {
                    return;
                };
                let confirm = confirm_take(info, side, loaded.state);
                let overwrite = confirm.is_some();
                (confirm, Resolution::Take { side, overwrite })
            }
            _ => (None, Resolution::Keep),
        };
        let asked = match (&confirm, self.conflict_info(&file), &self.loaded) {
            (None, ..) => None,
            (Some(_), Some(info), Some(loaded)) => Some(Asked {
                state: loaded.state,
                info: info.clone(),
            }),
            // 列表刚刚变了，不知道问的是哪一次
            _ => return,
        };
        let action = Action::Resolve(how, asked, vec![file]);
        match confirm {
            Some(confirm) => self.ask(confirm, action, window, cx),
            None => self.write(action, cx),
        }
    }

    fn open_merge(&mut self, tool_id: String, file: String, cx: &mut Context<Self>) {
        let Some(repo) = self.sync.repo().map(str::to_string) else {
            return;
        };
        let label = self
            .tools()
            .and_then(|c| c.tools.iter().find(|t| t.id == tool_id))
            .map(|t| t.label.clone());
        let (Some(label), None) = (label, self.open_tool(&file)) else {
            return;
        };
        self.write_error = None;
        self.open_tools.push(OpenTool {
            repo: repo.clone(),
            file: file.clone(),
            label,
        });
        cx.notify();
        let exit = Arc::new(Exit::default());
        let work = cx.background_executor().spawn({
            let (repo, file, exit) = (repo.clone(), file.clone(), exit.clone());
            async move { launch(&repo, &tool_id, &file, exit) }
        });
        cx.spawn(async move |this, cx| {
            let problem = match work.await {
                Ok(()) => exit_problem(&exit.wait().await),
                Err(e) => Some(e.message),
            };
            let _ = this.update(cx, |this, cx| {
                this.open_tools.retain(|t| t.file != file || t.repo != repo);
                cx.notify();
                if this.sync.repo().is_some_and(|now| same_repo(now, &repo)) {
                    if let Some(problem) = problem {
                        this.write_error = Some(format!("合并 {file}：{problem}"));
                    }
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    /// 右键点中的那个冲突文件能做什么：（菜单上的字，做什么）。
    pub(super) fn conflict_picks(&self, file: &str) -> Vec<(String, Pick)> {
        let (Some(view), Some(info), Some(loaded)) = (
            self.conflict_of(file),
            self.conflict_info(file),
            &self.loaded,
        ) else {
            return Vec::new();
        };
        let mut picks = Vec::new();
        if let Some(tools) = self.tools().filter(|_| can_merge(info)) {
            let (first, others) = merge_tools(tools, file);
            // 无冲突标记的文件按钮里没有合并，菜单里仍然给：想重来一遍时用
            for tool in first.into_iter().chain(others) {
                let text = format!("在 {} 中解决", tool.label);
                picks.push((text, Pick::MergeWith(tool.id.clone())));
            }
        }
        for action in view.actions {
            let text = match action {
                // 菜单里本来就有 Stage
                ConflictAction::OpenMerge | ConflictAction::Stage => continue,
                ConflictAction::Keep => "保留修改后的文件",
                ConflictAction::Delete => "删除文件…",
                ConflictAction::Take(side) => side_label(loaded.state, side),
            };
            picks.push((text.to_string(), Pick::Do(action)));
        }
        picks
    }

    /// 右侧顶部那一块：这是什么冲突，能怎么办；以及下面还要不要显示 diff。
    pub(super) fn conflict_notice(&self, cx: &mut Context<Self>) -> Option<(AnyElement, bool)> {
        let file = self.active()?.row;
        let view = self.conflict_of(&file)?;
        let state = self.loaded.as_ref()?.state;
        let open = self.open_tool(&file);
        let busy = self.sync.busy();
        let buttons = view.actions.iter().filter_map(|action| {
            let action = *action;
            let (id, text) = match action {
                ConflictAction::OpenMerge => {
                    let (_, label) = self.merge_tool(&file)?;
                    ("conflict-merge", format!("在 {label} 中解决"))
                }
                ConflictAction::Stage => ("conflict-stage", "Stage".to_string()),
                ConflictAction::Keep => ("conflict-keep", "保留修改后的文件".to_string()),
                ConflictAction::Delete => ("conflict-delete", "删除文件…".to_string()),
                ConflictAction::Take(side) => (
                    match side {
                        Side::Ours => "conflict-ours",
                        Side::Theirs => "conflict-theirs",
                    },
                    side_label(state, side).to_string(),
                ),
            };
            // 工具开着时再开一次会被引擎拒绝；先 Stage 的话，工具之后存盘的结果就漏在外面了
            let off = open.is_some() || (busy && action != ConflictAction::OpenMerge);
            let file = file.clone();
            Some(
                div()
                    .id(id)
                    .flex_none()
                    .px(px(10.))
                    .py(px(3.))
                    .rounded_sm()
                    .child(text)
                    .map(|d| {
                        if off {
                            return d.bg(rgb(theme::RAISED_OFF)).text_color(rgb(theme::META));
                        }
                        d.bg(rgb(theme::RAISED))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
                            .when(action == ConflictAction::Delete, |d| {
                                d.text_color(rgb(theme::ERROR))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.resolve(Pick::Do(action), file.clone(), window, cx);
                            }))
                    }),
            )
        });
        let buttons: Vec<_> = buttons.collect();
        let tool_note = open.map(|t| {
            format!(
                "已在 {} 里打开。存盘并关掉它之后，回到这里检查结果再 Stage",
                t.label
            )
        });
        let config_problem = match self.loaded.as_ref()?.tools.as_ref() {
            Some(Err(e)) => Some(format!("外部工具的配置读不出来：{e}")),
            _ => None,
        };
        let show_diff = view.show_diff;
        let line = |text: String, color: u32| div().text_color(rgb(color)).child(text);
        Some((
            div()
                .id("conflict-notice")
                .flex_none()
                .max_h(px(220.))
                .overflow_y_scroll()
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(10.))
                        .child(
                            line(file.clone(), theme::FG)
                                .truncate()
                                .font_weight(FontWeight::BOLD),
                        )
                        .child(line(view.heading, theme::WARN))
                        .when(!view.body.is_empty(), |d| {
                            d.child(line(view.body, theme::FG))
                        })
                        .children(view.same_as_head.map(|t| line(t.to_string(), theme::FG)))
                        .children(config_problem.map(|t| line(t, theme::ERROR)))
                        .children(tool_note.map(|t| line(t, theme::FG)))
                        .when(!buttons.is_empty(), |d| {
                            d.child(div().flex().flex_wrap().gap(px(8.)).children(buttons))
                        }),
                )
                .into_any_element(),
            show_diff,
        ))
    }
}

/// 在后台线程调用。每次都重读配置：改完不用重开窗口。
fn launch(repo: &str, tool_id: &str, file: &str, exit: Arc<Exit>) -> Result<(), GitError> {
    let path = prefs_file::external_tools()
        .ok_or_else(|| GitError::new("external_tools_config", "找不到配置目录"))?;
    let cfg = external_tools_config::load_from(&path)?;
    let tool = external_tools_config::find_tool(&cfg, tool_id)?.clone();
    let (worktree, name) = (repo.to_string(), file.to_string());
    open_external_merge(repo, &cfg, &path, tool_id, file, move |report| {
        exit.put(exit_event(&worktree, &name, &tool, report));
    })
}
