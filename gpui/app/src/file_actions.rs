//! 对文件动手的入口：右键菜单、Delete 键、确认框，以及交给后台的那一步。
//!
//! 丢弃会删掉用户的改动，撤不回来。所以每条路都先过 [`LocalChanges::discard`] 的确认框，
//! 真正动手前再算一遍会发生什么：和框里写的不一样，就什么都不做。

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use jkk_core::engine::conflicts::{read_conflicts, ConflictCase};
use jkk_core::engine::diff::DiffHunk;
use jkk_core::engine::external_diff::DiffTarget;
use jkk_core::engine::git_read::unmerged_paths;
use jkk_core::engine::ops::{discard_plan, DiscardPlan};
use jkk_core::engine::stage_block::Sides;
use jkk_core::error::GitError;
use jkk_core::vcs;
use jkk_view::changes::confirm::{self, Confirm, Discard};
use jkk_view::changes::selection::{self, is_dir_row, row_path, Click, Section};
use jkk_view::history::{target_for_change, target_for_workdir, Target};

use super::conflicts::{Asked, Pick, Resolution};
use super::{index, write_block, write_index, LocalChanges};
use crate::ask;
use crate::file_menu::{FileAsk, FileMenu, Tools};

const CHANGED: &str = "没有丢弃任何文件。这些文件刚刚又变了，请重新丢弃一次";

/// 一次写操作。路径都是文件，文件夹已经展开。
#[derive(Clone)]
pub(super) enum Action {
    /// Unstaged 里的暂存，Staged 里的取消暂存
    /// 最后一项是问过用户、仍要暂存的冲突文件
    Move(Section, Vec<String>, Vec<String>),
    /// 同上，但只动一个文件里的一块
    Block(Section, [String; 1], DiffHunk, Sides),
    Discard(Section, Discard),
    /// 冲突文件整个取一种结果，只有一个文件。问过的话，动手前核对还是不是那一次冲突
    Resolve(Resolution, Option<Asked>, Vec<String>),
}

impl Action {
    pub(super) fn target(&self) -> (Section, &[String]) {
        match self {
            Action::Move(section, paths, _) => (*section, paths),
            Action::Block(section, path, _, _) => (*section, path),
            Action::Discard(section, discard) => (*section, &discard.files),
            Action::Resolve(_, _, files) => (Section::Unstaged, files),
        }
    }

    /// 在后台线程调用。
    pub(super) fn run(&self, repo: &str) -> Result<(), GitError> {
        match self {
            Action::Move(section, paths, asked) => {
                if *section == Section::Unstaged {
                    refuse_new_conflicts(repo, paths, asked)?;
                }
                write_index(repo, *section, paths)
            }
            Action::Block(section, [path], hunk, sides) => {
                write_block(repo, *section, path, hunk, sides)
            }
            Action::Discard(section, d) => discard_files(repo, *section, &d.files, &d.plan),
            Action::Resolve(how, asked, files) => {
                asked.as_ref().map_or(Ok(()), |a| a.check(repo))?;
                files.iter().try_for_each(|f| how.run(repo, f))
            }
        }
    }
}

/// 暂存冲突文件等于标成已解决。列表可能还没刷新，所以动手前现查：有没问过用户的冲突标记就整批不动。
fn refuse_new_conflicts(repo: &str, paths: &[String], asked: &[String]) -> Result<(), GitError> {
    let picked: HashSet<&String> = paths.iter().collect();
    let asked: HashSet<&String> = asked.iter().collect();
    let mut new = unmerged_paths(repo)?;
    new.retain(|p| picked.contains(p) && !asked.contains(p));
    // 要读全仓库的冲突文件，有一个读不出来就失败，所以只在真的牵涉到时才读；读不出来当作有标记
    if !new.is_empty() {
        if let Ok(all) = read_conflicts(repo) {
            let clean = all.iter().filter(|c| c.case != ConflictCase::Markers);
            let clean: HashSet<&String> = clean.map(|c| &c.path).collect();
            new.retain(|p| !clean.contains(p));
        }
    }
    let Some(first) = new.first() else {
        return Ok(());
    };
    let what = match new.len() {
        1 => format!("{first} 可能还有冲突标记"),
        n => format!("{first} 等 {n} 个文件可能还有冲突标记"),
    };
    Err(GitError::new(
        "new_conflict",
        format!("没有暂存任何文件：{what}。列表已经重新读取，确实要暂存就再点一次"),
    ))
}

/// 不登记成自己的 index 写入：它还会改工作区，多刷新一次比漏掉变化好。
pub(super) fn discard_files(
    repo: &str,
    section: Section,
    paths: &[String],
    shown: &DiscardPlan,
) -> Result<(), GitError> {
    // 空路径在 git 里是「全部」。引擎也拦，这里不靠它
    if paths.is_empty() {
        return Ok(());
    }
    let staged = section == Section::Staged;
    // 用户答应的是框里写的那些：磁盘上又变了，就什么都不做
    if discard_plan(repo, paths, staged)? != *shown {
        return Err(GitError::new("discard_changed", CHANGED));
    }
    vcs::backend_for(repo)?.discard(paths, staged)
}

impl EventEmitter<FileAsk> for LocalChanges {}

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

    /// 先让引擎算出会发生什么，再弹确认框。
    pub(super) fn discard(
        &mut self,
        section: Section,
        paths: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || self.too_busy(section, cx) {
            return;
        }
        // 正在算上一次的：再按 Delete 不能叠出第二个框
        if self.planning {
            self.too_soon = Some(section);
            cx.notify();
            return;
        }
        let (Some(repo), Some(loaded)) = (self.sync.repo().map(str::to_string), &self.loaded)
        else {
            return;
        };
        let files = match confirm::discard_targets(paths, section, &loaded.status) {
            Ok(files) if files.is_empty() => return,
            Ok(files) => files,
            Err(why) => return self.refuse(why, cx),
        };
        self.planning = true;
        let session = self.sync.session();
        let asked = files.clone();
        let work = cx
            .background_executor()
            .spawn(async move { discard_plan(&repo, &asked, section == Section::Staged) });
        cx.spawn_in(window, async move |this, cx| {
            let plan = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.planning = false;
                this.too_soon = None;
                cx.notify();
                if this.sync.session() != session || this.too_busy(section, cx) {
                    return;
                }
                // 切到了别的标签页或别的页：框会盖在不相干的内容上，点下去动的却是这里
                if !this.visible {
                    let why = "没有丢弃：确认之前切到了别处，要的话再丢弃一次";
                    return this.refuse(why.to_string(), cx);
                }
                // 等的时候开了别的框：不盖上去，免得本来要点那个框的一下落在 Discard 上
                if window.has_active_dialog(cx) {
                    return;
                }
                match plan {
                    Err(e) => this.refuse(e.message, cx),
                    Ok(_) if !this.still_listed(section, &files) => {
                        this.refuse(CHANGED.to_string(), cx);
                    }
                    Ok(plan) => {
                        let Some(loaded) = &this.loaded else { return };
                        let d = confirm::describe_discard(files, plan, section, &loaded.status);
                        this.ask(d.confirm.clone(), Action::Discard(section, d), window, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn refuse(&mut self, why: String, cx: &mut Context<Self>) {
        self.write_error = Some(why);
        cx.notify();
    }

    fn still_listed(&self, section: Section, files: &[String]) -> bool {
        self.loaded.as_ref().is_some_and(|l| {
            confirm::discard_targets(files, section, &l.status).is_ok_and(|now| now == files)
        })
    }

    /// 上一次写操作还没完：在区头说一声，不排队。
    pub(super) fn too_busy(&mut self, section: Section, cx: &mut Context<Self>) -> bool {
        let busy = self.sync.busy();
        if busy {
            self.too_soon = Some(section);
            cx.notify();
        }
        busy
    }

    /// 在确认框里点了继续。
    fn confirmed(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.too_busy(action.target().0, cx) {
            return;
        }
        if let Action::Discard(section, shown) = &action {
            if !self.still_listed(*section, &shown.files) {
                return self.refuse(CHANGED.to_string(), cx);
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
        ask::confirm(confirm, true, window, cx, move |_, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.sync.session() == session {
                    this.confirmed(action.clone(), cx);
                }
            });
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
        move |menu, window, cx| {
            let targets = this.update(cx, |this, cx| this.pick_for_menu(section, &key, cx));
            match targets {
                Ok(Some(picked)) => fill_menu(menu, this.clone(), section, picked, window, cx),
                // 行已经不在了：空菜单不会弹出来
                _ => menu,
            }
        }
    }

    /// 右键点中一行：点在已选中的行上时整片保持不变，免得选了五个却只动到一个。
    fn pick_for_menu(
        &mut self,
        section: Section,
        key: &str,
        cx: &mut Context<Self>,
    ) -> Option<Picked> {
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
        let copied = copied.collect();
        let resolve = match (section, files.as_slice()) {
            (Section::Unstaged, [file]) => self.conflict_picks(file),
            _ => Vec::new(),
        };
        let shared = self.shared_menu(section, key);
        Some(Picked {
            files,
            copied,
            resolve,
            shared,
            session: self.sync.session(),
        })
    }

    /// 各处都一样的那几项。只看右键点中的这一个，不跟随多选：一次弹出一堆窗口没有用。
    fn shared_menu(&self, section: Section, key: &str) -> FileMenu {
        let path = row_path(key).to_string();
        if is_dir_row(key) {
            return FileMenu {
                path,
                history: None,
                tools: Tools::None,
            };
        }
        let file = path.clone();
        let tools = match section {
            _ if self.is_conflicted(key) => Tools::EditOnly,
            Section::Unstaged => Tools::Diff(DiffTarget::Unstaged { file }),
            Section::Staged => Tools::Diff(DiffTarget::Staged { file }),
        };
        FileMenu {
            history: Some(self.history_of(&path)),
            path,
            tools,
        }
    }

    /// 从这里或命令窗口看一个文件的历史。状态还没读到时当它没有改动。
    pub fn history_of(&self, path: &str) -> Result<Target, &'static str> {
        match &self.loaded {
            Some(l) => target_for_change(path, &l.status, l.conflicts.as_deref()),
            None => Ok(target_for_workdir(path, true)),
        }
    }
}

/// 右键点中了什么。
struct Picked {
    /// 会动到的文件
    files: Vec<String>,
    /// 要复制的路径
    copied: Vec<String>,
    /// 点中的是一个冲突文件时，解决它的办法
    resolve: Vec<(String, Pick)>,
    shared: FileMenu,
    session: u64,
}

fn fill_menu(
    mut menu: PopupMenu,
    this: WeakEntity<LocalChanges>,
    section: Section,
    picked: Picked,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Picked {
        files,
        copied,
        resolve,
        shared,
        session,
    } = picked;
    if let ([file], false) = (files.as_slice(), resolve.is_empty()) {
        for (text, pick) in resolve {
            let (this, file) = (this.clone(), file.clone());
            menu = menu.item(PopupMenuItem::new(text).on_click(move |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.sync.session() == session {
                        this.resolve(pick.clone(), file.clone(), window, cx);
                    }
                });
            }));
        }
        menu = menu.separator();
    }
    let count = match files.len() {
        n if n > 1 => format!(" ({n})"),
        _ => String::new(),
    };
    let verb = match section {
        Section::Unstaged => "暂存",
        Section::Staged => "取消暂存",
    };
    let copy = match copied.len() {
        n if n > 1 => format!("复制路径 ({n})"),
        _ => "复制路径".to_string(),
    };
    let files = Rc::new(files);
    let (this2, files2) = (this.clone(), files.clone());
    let this3 = this.clone();
    menu = menu
        .item(
            PopupMenuItem::new(format!("{verb}{count}")).on_click(move |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.sync.session() == session {
                        this.act(section, files.to_vec(), window, cx);
                    }
                });
            }),
        )
        .item(
            PopupMenuItem::new(format!("丢弃改动{count}…（Del）"))
                .danger()
                .on_click(move |_, window, cx| {
                    let _ = this2.update(cx, |this, cx| {
                        if this.sync.session() == session {
                            this.discard(section, &files2, window, cx);
                        }
                    });
                }),
        )
        .separator();
    menu = shared.fill(menu, window, cx, move |ask, cx| {
        let _ = this3.update(cx, |this, cx| {
            if this.sync.session() == session {
                cx.emit(ask);
            }
        });
    });
    menu.item(PopupMenuItem::new(copy).on_click(move |_, _, cx| {
        let what = if copied.len() > 1 {
            format!(" {} 个路径", copied.len())
        } else {
            "路径".to_string()
        };
        crate::copied::copy(&what, copied.join("\n"), cx);
    }))
}
