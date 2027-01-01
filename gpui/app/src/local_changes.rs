//! 本地改动：Unstaged / Staged 两棵树 + 选中文件的 diff + 提交框。对应 Tauri 版 `LocalChangesView.tsx`。
//!
//! 工作区状态只在这里读。写 index 时监听不会为自己的写入补刷新，所以写完由这里重读。

#[path = "commit_box.rs"]
mod commit_box;
#[path = "conflicts.rs"]
mod conflicts;
#[path = "file_actions.rs"]
mod file_actions;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::conflicts::{read_conflicts, ConflictCase, ConflictInfo};
use jkk_core::engine::diff::{self, DiffHunk, StatusData};
use jkk_core::engine::external_tools_config::ExternalToolsConfig;
use jkk_core::engine::repo;
use jkk_core::engine::repo_watch::OwnIndexWrite;
use jkk_core::engine::stage_block::{self, Sides};
use jkk_core::error::GitError;
use jkk_core::vcs::{self, RepoKind};
use jkk_view::changes::commit::Draft;
use jkk_view::changes::commit::Facts;
use jkk_view::changes::confirm::stage_conflicts;
use jkk_view::changes::pace::Pace;
use jkk_view::changes::selection::{
    self, dir_row_key, is_dir_row, marks, row_path, Acted, Active, Changes, Click, Mark, Section,
    Selection,
};
use jkk_view::changes::sync::{Landed, Sync, Write};
use jkk_view::commit::file_tree::{visible_rows, RowKind, TreeRow};
use jkk_view::diff::prefs::DiffPrefs;

use crate::detail::{line_counts, note, status_style, FILE_ROW_HEIGHT};
use crate::diff_pane::{BlockClicked, DiffPane, PrefsStore, Shown};
use crate::icons::icon;
use crate::panes::{self, Fixed, Pane, Shared};
use crate::prepare::{prepare, Prepared};
use crate::svn_state::Known;
use crate::theme;
use commit_box::{svn_head, CommitBox, SvnHead};
use conflicts::OpenTool;
use file_actions::Action;

/// 读回来的一份工作区状态。
struct Loaded {
    status: StatusData,
    changes: Changes,
    /// 冲突文件的分类；没读到时为 None
    conflicts: Option<Vec<ConflictInfo>>,
    /// 外部合并工具的配置，或读不出来的原因。没有冲突时不读
    tools: Option<Result<ExternalToolsConfig, String>>,
    /// 每个区里文件的增删行数。冲突文件没有：引擎给它的永远是 0/0
    counts: [HashMap<String, (usize, usize)>; 2],
    kind: RepoKind,
    /// 停在哪个操作中间，见 `repo::state`
    state: &'static str,
    has_head: bool,
    head: SvnHead,
}

impl Loaded {
    fn facts(&self) -> Facts<'_> {
        let conflicted = |f: &&diff::FileChange| f.status == "conflicted";
        Facts {
            kind: self.kind,
            state: self.state,
            conflicts: self.status.unstaged.iter().filter(conflicted).count(),
            staged: self.status.staged.len(),
            has_head: self.has_head,
            on_baseline: self.head.on_baseline,
        }
    }
}

/// 一个区在界面上的状态。
struct SectionView {
    /// 收起的目录。没记的一律展开，新冒出来的目录才看得见
    collapsed: HashSet<String>,
    rows: Vec<TreeRow>,
    /// 与 `rows` 一一对应的 key，选中按它算
    keys: Vec<String>,
    marks: Vec<Mark>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
}

/// 暂存、提交之类没做成。外框要在看不见这一页时替它说。
pub struct WriteFailed(pub String);

impl EventEmitter<WriteFailed> for LocalChanges {}

pub struct LocalChanges {
    /// 当前仓库，以及读写的先后
    sync: Sync,
    /// 文件变化引起的扫描隔多久一次
    pace: Pace,
    /// 等着到点再扫；丢掉就不扫了
    _paced: Option<Task<()>>,
    /// 上次核对的 SVN 状态，提交前用
    svn: Option<Arc<Known>>,
    loaded: Option<Loaded>,
    read_error: Option<String>,
    write_error: Option<String>,
    selection: Selection,
    sections: [SectionView; 2],
    /// 按住拖动的起点
    drag: Option<(Section, String)>,
    /// 正在算丢弃会做什么，确认框还没弹出来
    planning: bool,
    /// 上一次单击的行。两次点击之间列表可能刷新过，双击要确认点的是同一行
    last_click: Option<(Section, String)>,
    /// 看不见时不读 diff
    visible: bool,
    /// 上一次操作还没完时又双击了哪个区，要说一声，不能没反应
    too_soon: Option<Section>,
    /// 正开着的外部合并工具。换仓库也留着，换回来还看得到
    open_tools: Vec<OpenTool>,
    commit_box: CommitBox,
    prefs: DiffPrefs,
    pane: Entity<DiffPane>,
    split: Pane<Fixed>,
    lists_split: Pane<Shared>,
}

fn index(section: Section) -> usize {
    match section {
        Section::Unstaged => 0,
        Section::Staged => 1,
    }
}

fn row_key(row: &TreeRow) -> String {
    match row.kind {
        RowKind::Dir { .. } => dir_row_key(&row.path),
        RowKind::File { .. } => row.path.clone(),
    }
}

/// 状态与冲突信息。在后台线程调用。
fn read(path: &str) -> Result<Loaded, String> {
    let status = diff::read_status(path).map_err(|e| e.message)?;
    let counts = [&status.unstaged, &status.staged].map(|files| {
        files
            .iter()
            .filter(|f| f.status != "conflicted")
            .map(|f| (f.path.clone(), (f.additions, f.deletions)))
            .collect()
    });
    let conflicted = status.unstaged.iter().any(|f| f.status == "conflicted");
    Ok(Loaded {
        tools: conflicted.then(crate::external::read_tools),
        changes: Changes::build(&status),
        // 读不出来就当没读到，暂存前会因此多问一次
        conflicts: read_conflicts(path).ok(),
        counts,
        kind: vcs::detect_repo_kind(path),
        head: svn_head(path),
        state: repo::state(path).map_err(|e| e.message)?,
        has_head: !repo::open(path)
            .map_err(|e| e.message)?
            .head_hash
            .is_empty(),
        status,
    })
}

fn write_index(repo: &str, section: Section, paths: &[String]) -> Result<(), GitError> {
    let _own = OwnIndexWrite::begin(repo);
    let vcs = vcs::backend_for(repo)?;
    match section {
        Section::Unstaged => vcs.stage(paths),
        Section::Staged => vcs.unstage(paths),
    }
}

fn write_block(
    repo: &str,
    section: Section,
    path: &str,
    hunk: &DiffHunk,
    sides: &Sides,
) -> Result<(), GitError> {
    let _own = OwnIndexWrite::begin(repo);
    let vcs = vcs::backend_for(repo)?;
    match section {
        Section::Unstaged => vcs.stage_block(path, hunk, sides),
        Section::Staged => vcs.unstage_block(path, hunk, sides),
    }
}

impl LocalChanges {
    pub fn new(
        prefs_store: Entity<PrefsStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&prefs_store, |this: &mut Self, store, cx| {
            let prefs = store.read(cx).get();
            let old = std::mem::replace(&mut this.prefs, prefs);
            // 分栏和换行由面板自己换画法
            if old.backend() != prefs.backend()
                || (old.ignore_eol, old.show_invisibles)
                    != (prefs.ignore_eol, prefs.show_invisibles)
            {
                this.show_diff(cx);
            }
        })
        .detach();
        let section = |cx: &mut Context<Self>| SectionView {
            collapsed: HashSet::new(),
            rows: Vec::new(),
            keys: Vec::new(),
            marks: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        };
        let pane = cx.new(|cx| DiffPane::new(prefs_store.clone(), cx));
        cx.subscribe(&pane, |this: &mut Self, _, clicked: &BlockClicked, cx| {
            this.act_on_block(clicked, cx);
        })
        .detach();
        LocalChanges {
            sync: Sync::default(),
            pace: Pace::default(),
            _paced: None,
            svn: None,
            loaded: None,
            read_error: None,
            write_error: None,
            selection: Selection::default(),
            sections: [section(cx), section(cx)],
            drag: None,
            planning: false,
            last_click: None,
            visible: false,
            too_soon: None,
            open_tools: Vec::new(),
            commit_box: CommitBox::new(window, cx),
            prefs: prefs_store.read(cx).get(),
            pane,
            split: Pane::<Fixed>::new(&panes::CHANGES, cx),
            lists_split: Pane::<Shared>::new(&panes::CHANGES_LISTS, cx),
        }
    }

    /// 换仓库。之前那个仓库还没回来的结果作废。
    pub fn set_repo(&mut self, repo: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let failure = self
            .commit_box
            .switch(self.sync.repo(), repo.as_deref(), window, cx);
        self.sync.open(repo);
        self.pace = Pace::default();
        self._paced = None;
        self.svn = None;
        self.too_soon = None;
        self.loaded = None;
        self.read_error = None;
        self.write_error = failure;
        self.selection = Selection::default();
        self.drag = None;
        self.last_click = None;
        for s in &mut self.sections {
            s.collapsed.clear();
            s.scroll = UniformListScrollHandle::new();
        }
        self.rebuild_rows();
        self.pane.update(cx, |pane, cx| pane.clear(cx));
        self.refresh(cx);
    }

    /// 对未暂存的第一个文件按 Delete，给测试用。
    #[cfg(test)]
    pub fn discard_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let loaded = self.loaded.as_ref();
        let first = loaded.and_then(|l| l.status.unstaged.first().map(|f| f.path.clone()));
        let first: Vec<_> = first.into_iter().collect();
        self.discard(Section::Unstaged, &first, window, cx);
    }

    #[cfg(test)]
    pub fn pane(&self) -> &Entity<DiffPane> {
        &self.pane
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.write_error.as_deref()
    }

    #[cfg(test)]
    pub fn commit_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit(Vec::new(), window, cx);
    }

    /// 提交框里还没提交的说明。
    pub fn draft(&self, cx: &App) -> Draft {
        self.commit_box.draft(cx)
    }

    pub fn restore_draft(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_box.fill(draft, window, cx);
        cx.notify();
    }

    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if visible != self.visible {
            self.visible = visible;
            self.show_diff(cx);
        }
    }

    pub fn set_svn(&mut self, known: Option<Arc<Known>>) {
        self.svn = known;
    }

    /// 改动的文件数；没读回来或读失败时为 None，不谎称没有改动。
    pub fn count(&self) -> Option<usize> {
        let loaded = self.loaded.as_ref().filter(|_| self.read_error.is_none())?;
        Some(loaded.status.unstaged.len() + loaded.status.staged.len())
    }

    /// 正在暂存、提交，或别处正在写。
    pub fn busy(&self) -> bool {
        self.sync.busy()
    }

    /// 暂存着的文件，不含新增的：更新之后新增的仍是暂存着，别的要重新暂存。
    pub fn staged_edits(&self) -> Vec<String> {
        let staged = self.loaded.iter().flat_map(|l| &l.status.staged);
        staged
            .filter(|f| f.status != "added")
            .map(|f| f.path.clone())
            .collect()
    }

    /// 别处要写这个仓库（检出）：和暂存、提交共用一把锁。正忙时返回 None。
    pub fn begin_outside_write(&mut self, cx: &mut Context<Self>) -> Option<Write> {
        let ticket = self.sync.begin_write(None);
        cx.notify();
        ticket
    }

    /// 写完了，不论成败。返回 true 时写的就是现在开着的仓库。
    pub fn end_outside_write(&mut self, ticket: Write, ok: bool, cx: &mut Context<Self>) -> bool {
        let here = self.sync.end_write(ticket, ok);
        if here {
            self.refresh(cx);
        }
        cx.notify();
        here
    }

    /// 监听说文件变了。
    pub fn files_changed(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if self.pace.changed(self.sync.reading(), now) {
            self.refresh(cx);
        } else {
            self.read_later(cx);
        }
    }

    /// 有攒着的变化、又没在读，就定好到点再读。已经定了的不另定。
    fn read_later(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if self._paced.is_some() || self.sync.reading() {
            return;
        }
        let Some(wait) = self.pace.wait(now) else {
            return;
        };
        self._paced = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| this.refresh(cx));
        }));
    }

    /// 有没有定好到点再扫的。
    #[cfg(test)]
    pub fn paced(&self) -> bool {
        self._paced.is_some()
    }

    /// 还有变化没扫到。
    #[cfg(test)]
    pub fn owes_a_read(&self, cx: &App) -> bool {
        self.pace.wait(cx.background_executor().now()).is_some()
    }

    /// 当作刚扫了这么久。
    #[cfg(test)]
    pub fn last_read_took(&mut self, took: std::time::Duration, cx: &App) {
        let now = cx.background_executor().now();
        self.pace
            .finished(now.checked_sub(took).unwrap_or(now), now);
    }

    /// 立刻重读状态：自己改了仓库时用，不等间隔。正在读时不另起一个，读完再补一次。
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.sync.repo().map(str::to_string) else {
            return;
        };
        let Some(ticket) = self.sync.begin_read() else {
            return;
        };
        self.pace.started();
        // 定好的那次由这一遍代劳；留着会在读的中途到点，读完马上又来一遍
        self._paced = None;
        let started = cx.background_executor().now();
        let work = cx.background_executor().spawn(async move { read(&repo) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let landed = this.sync.end_read(ticket);
                if landed != Landed::Ignore {
                    this.pace.finished(started, cx.background_executor().now());
                }
                let again = match landed {
                    Landed::Ignore => return,
                    Landed::Reread => true,
                    Landed::Use { again } => {
                        this.install(result, cx);
                        again
                    }
                };
                if again {
                    this.refresh(cx);
                } else {
                    this.read_later(cx);
                }
            });
        })
        .detach();
    }

    fn install(&mut self, result: Result<Loaded, String>, cx: &mut Context<Self>) {
        cx.notify();
        self.too_soon = None;
        let loaded = match result {
            Ok(loaded) => loaded,
            // 已经有的列表留着：git 正在写的那一瞬间读不到是常事
            Err(e) => {
                self.read_error = Some(e);
                return;
            }
        };
        self.read_error = None;
        let selection = std::mem::take(&mut self.selection);
        self.selection = match self.sync.take_acted() {
            Some(acted) => loaded.changes.after_action(selection, &acted),
            None => loaded.changes.reconcile(selection),
        };
        for section in [Section::Unstaged, Section::Staged] {
            let collapsed = &mut self.sections[index(section)].collapsed;
            if !collapsed.is_empty() {
                // 目录整个离开列表就忘掉它收起过：再出现的是新改动，该展开给人看
                let all = loaded.changes.section(section).visible_rows(&|_| true);
                let dirs: HashSet<&str> = all
                    .iter()
                    .filter(|key| is_dir_row(key))
                    .map(|key| row_path(key))
                    .collect();
                collapsed.retain(|dir| dirs.contains(dir.as_str()));
            }
        }
        self.loaded = Some(loaded);
        self.rebuild_rows();
        // 终端里 `git add` 会让选中跟到另一个区，落在收起的目录里就看不见了
        for section in [Section::Unstaged, Section::Staged] {
            let keys = &self.sections[index(section)].keys;
            self.selection = selection::prune_hidden(&self.selection, section, keys);
        }
        self.rebuild_marks();
        self.show_diff(cx);
    }

    fn rebuild_rows(&mut self) {
        for section in [Section::Unstaged, Section::Staged] {
            let view = &mut self.sections[index(section)];
            let collapsed = &view.collapsed;
            view.rows = match &self.loaded {
                Some(l) => visible_rows(&l.changes.section(section).nodes, &|dir| {
                    !collapsed.contains(dir)
                }),
                None => Vec::new(),
            };
            view.keys = view.rows.iter().map(row_key).collect();
        }
        self.rebuild_marks();
    }

    fn rebuild_marks(&mut self) {
        // 没有选中时右侧默认显示第一个文件，标出是哪个
        let shown = self.selection.rows.is_empty().then(|| self.active());
        let shown = shown.flatten();
        for section in [Section::Unstaged, Section::Staged] {
            let view = &mut self.sections[index(section)];
            let selected: &[String] = if self.selection.section == Some(section) {
                &self.selection.rows
            } else {
                &[]
            };
            view.marks = marks(&view.keys, selected);
            if let Some(shown) = shown.as_ref().filter(|a| a.section == section) {
                selection::mark_shown(&mut view.marks, &view.keys, &shown.row);
            }
        }
    }

    fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if self.selection == selection {
            return;
        }
        let before = self.active();
        self.selection = selection;
        self.rebuild_marks();
        if self.active() != before {
            self.show_diff(cx);
        }
        cx.notify();
    }

    fn active(&self) -> Option<Active> {
        self.loaded.as_ref()?.changes.active(&self.selection)
    }

    /// 让右侧显示当前那一项。同一个文件重读时，面板会停在原来那一行。
    fn show_diff(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let (Some(loaded), Some(repo)) = (&self.loaded, self.sync.repo().map(str::to_string))
        else {
            self.pane.update(cx, |pane, cx| pane.clear(cx));
            return;
        };
        let Some(active) = loaded.changes.active(&self.selection) else {
            self.pane.update(cx, |pane, cx| pane.clear(cx));
            return;
        };
        let Some(scope) = active.diff_scope() else {
            let files = loaded
                .changes
                .section(active.section)
                .expand(std::slice::from_ref(&active.row));
            let text = format!(
                "已选中文件夹 {}，{} 个文件。点其中的文件查看改动；双击可整个{}。",
                row_path(&active.row),
                files.len(),
                match active.section {
                    Section::Unstaged => "暂存",
                    Section::Staged => "取消暂存",
                },
            );
            self.pane.update(cx, |pane, cx| pane.note(text, cx));
            return;
        };
        let conflict = match active.section {
            Section::Unstaged => self.conflict_of(&active.row),
            Section::Staged => None,
        };
        if conflict.is_some_and(|v| !v.show_diff) {
            // 这时不画面板；清掉上一个文件的内容，免得之后闪一下
            self.pane.update(cx, |pane, cx| pane.note("", cx));
            return;
        }
        let key = scope.clone();
        let shown = Shown {
            block: Some(match active.section {
                Section::Unstaged => "暂存这一块",
                Section::Staged => "取消暂存这一块",
            }),
            ..Shown::default()
        };
        let staged = active.section == Section::Staged;
        let read = move |prefs: &DiffPrefs| {
            // 先记两侧再读：反过来的话，中间变的那一下动手时发现不了。新增、删除的文件没有两侧
            let seen = stage_block::sides(&repo, &active.row, staged).ok();
            let data =
                diff::read_diff_with(&repo, scope, &prefs.backend()).map_err(|e| e.message)?;
            match data.files.iter().find(|f| f.path == active.row) {
                Some(file) => prepare(file, prefs).map(|mut p| {
                    if let Prepared::Files { sides, .. } = &mut p {
                        *sides = seen;
                    }
                    p
                }),
                None if prefs.ignore_whitespace => Ok(Prepared::Note(
                    "没有文本改动（忽略空白开着，只改了空白的文件不显示）",
                )),
                None => Ok(Prepared::Note("没有文本改动")),
            }
        };
        self.pane
            .update(cx, |pane, cx| pane.show(key, shown, read, cx));
    }

    /// 只暂存、或只取消暂存右侧显示的一块。
    fn act_on_block(&mut self, clicked: &BlockClicked, cx: &mut Context<Self>) {
        // 点下去之前换了文件：那一块不在眼前了
        let active = self
            .active()
            .filter(|a| a.diff_scope().as_ref() == Some(&clicked.key));
        let Some(active) = active else { return };
        if self.sync.busy() {
            self.too_soon = Some(active.section);
            cx.notify();
            return;
        }
        let (hunk, sides) = (clicked.hunk.clone(), clicked.sides.clone());
        self.write(Action::Block(active.section, [active.row], hunk, sides), cx);
    }

    /// 双击和区头按钮的唯一出口：Unstaged 里的暂存，Staged 里的取消暂存。
    pub fn act(
        &mut self,
        section: Section,
        paths: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        if self.sync.busy() {
            self.too_soon = Some(section);
            cx.notify();
            return;
        }
        let confirm = match (section, &self.loaded) {
            (Section::Unstaged, Some(l)) => {
                stage_conflicts(&paths, &l.status.unstaged, l.conflicts.as_deref())
            }
            _ => None,
        };
        match confirm {
            Some(confirm) => {
                // 框里列的是留着标记的和没读到的，答应的就是这些
                let asked = self.conflicted_among(&paths);
                let action = Action::Move(section, paths, asked);
                self.ask(confirm, action, window, cx);
            }
            None => self.write(Action::Move(section, paths, Vec::new()), cx),
        }
    }

    /// 这些文件里，列表上是冲突、又不能确定没有标记的。
    fn conflicted_among(&self, paths: &[String]) -> Vec<String> {
        let Some(l) = &self.loaded else {
            return Vec::new();
        };
        let picked: HashSet<&String> = paths.iter().collect();
        let clean: HashSet<&String> = l
            .conflicts
            .iter()
            .flatten()
            .filter(|c| c.case != ConflictCase::Markers)
            .map(|c| &c.path)
            .collect();
        l.status
            .unstaged
            .iter()
            .filter(|f| f.status == "conflicted")
            .map(|f| &f.path)
            .filter(|p| picked.contains(p) && !clean.contains(p))
            .cloned()
            .collect()
    }

    fn write(&mut self, action: Action, cx: &mut Context<Self>) {
        let (section, paths) = action.target();
        let paths = paths.to_vec();
        // 空路径在 git 里是「全部」，引擎也拦，这里先不发
        if paths.is_empty() {
            return;
        }
        let Some(repo) = self.sync.repo().map(str::to_string) else {
            return;
        };
        let partial = matches!(action, Action::Block(..));
        // 只动了右侧那个文件的一块，别的选中的没动
        let rows = if self.selection.section == Some(section) && !partial {
            self.selection.rows.clone()
        } else {
            Vec::new()
        };
        let acted = Acted {
            section,
            rows,
            files: paths,
            partial,
        };
        let Some(ticket) = self.sync.begin_write(Some(acted)) else {
            return;
        };
        self.write_error = None;
        let work = cx
            .background_executor()
            .spawn(async move { action.run(&repo) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                // 失败也要重读：git 可能写了一部分
                if let Err(e) = &result {
                    cx.emit(WriteFailed(e.message.clone()));
                }
                if this.sync.end_write(ticket, result.is_ok()) {
                    this.write_error = result.err().map(|e| e.message);
                    this.refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn row_clicked(
        &mut self,
        section: Section,
        key: String,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let m = event.modifiers();
        let how = if m.control {
            Click::Toggle
        } else if m.shift {
            Click::Range
        } else {
            Click::Plain
        };
        let row = (section, key);
        let twice = event.click_count() == 2 && self.last_click.as_ref() == Some(&row);
        // 带修饰键的连点是在多选，不是要暂存
        if twice && how == Click::Plain && !m.alt {
            self.last_click = None;
            let paths = match &self.loaded {
                Some(l) => l
                    .changes
                    .section(section)
                    .expand(std::slice::from_ref(&row.1)),
                None => return,
            };
            self.act(section, paths, window, cx);
            return;
        }
        let keys = &self.sections[index(section)].keys;
        let next = selection::click(&self.selection, section, keys, &row.1, how);
        self.last_click = Some(row);
        self.select(next, cx);
    }

    fn row_dragged(
        &mut self,
        section: Section,
        key: &str,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        let Some((from, anchor)) = &self.drag else {
            return;
        };
        // 在窗口外松开时收不到松开事件
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        // 还在按下的那一行里抖动不算拖
        let moved = anchor != key || self.selection.rows.len() > 1;
        if *from != section || !moved {
            return;
        }
        let next = selection::range(section, &self.sections[index(section)].keys, anchor, key);
        // 起点被刷新掉时换了新起点，记回来
        self.drag = next.anchor.clone().map(|anchor| (section, anchor));
        self.select(next, cx);
    }

    fn toggle_dir(&mut self, section: Section, dir: String, cx: &mut Context<Self>) {
        let view = &mut self.sections[index(section)];
        if !view.collapsed.remove(&dir) {
            view.collapsed.insert(dir);
        }
        self.rebuild_rows();
        let keys = &self.sections[index(section)].keys;
        let next = selection::prune_hidden(&self.selection, section, keys);
        self.select(next, cx);
        cx.notify();
    }

    /// 选中的换到另一边：未暂存的暂存，已暂存的取消暂存。没选中时什么都不做。
    fn move_selected(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else { return };
        if self.selection.section != Some(section) || self.selection.rows.is_empty() {
            return;
        }
        let paths = loaded.changes.selected_files(&self.selection);
        self.act(section, paths, window, cx);
    }

    fn section_list(&self, section: Section, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.sections[index(section)];
        let (title, action, name) = match section {
            Section::Unstaged => ("未暂存", "暂存", "unstaged"),
            Section::Staged => ("已暂存", "取消暂存", "staged"),
        };
        let total = self.loaded.as_ref().map(|l| match section {
            Section::Unstaged => l.status.unstaged.len(),
            Section::Staged => l.status.staged.len(),
        });
        let selected = if self.selection.section == Some(section) {
            self.selection.rows.len()
        } else {
            0
        };
        let label = if selected > 0 {
            format!("{action}所选")
        } else {
            format!("全部{action}")
        };
        let writing = self.sync.busy();
        let button = div()
            .id(name)
            .flex_none()
            .px(px(10.))
            .py(px(3.))
            .rounded(px(6.))
            .bg(rgb(theme::RAISED))
            .child(label)
            .map(|d| {
                if writing {
                    d.text_color(rgb(theme::META))
                } else {
                    d.cursor_pointer()
                        .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let Some(loaded) = &this.loaded else { return };
                            let here = this.selection.section == Some(section)
                                && !this.selection.rows.is_empty();
                            let paths = if here {
                                loaded.changes.selected_files(&this.selection)
                            } else {
                                loaded.changes.section(section).files()
                            };
                            this.act(section, paths, window, cx);
                        }))
                }
            });
        let header = div()
            .flex_none()
            .h(px(36.))
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(12.))
            .pr(px(8.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .children(total.map(|n| div().text_color(rgb(theme::META)).child(n.to_string())))
            .when(self.too_soon == Some(section), |d| {
                d.child(
                    div()
                        .text_color(rgb(theme::WARN))
                        .child("上一次还没完成，稍后再试"),
                )
            })
            .when(selected > 1, |d| {
                d.child(
                    div()
                        .text_color(rgb(theme::META))
                        .child(format!("已选 {selected}")),
                )
            })
            .child(div().flex_1())
            .when(total.is_some_and(|n| n > 0), |d| d.child(button));
        let list = div()
            .relative()
            .flex_1()
            .min_h_0()
            // 快捷键只在列表有焦点时生效，点一下行焦点就落在这里
            .track_focus(&view.focus)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let k = &event.keystroke;
                if k.key == "space" && !k.modifiers.modified() && !event.is_held {
                    cx.stop_propagation();
                    this.move_selected(section, window, cx);
                } else if k.key == "delete" && !k.modifiers.modified() && !event.is_held {
                    cx.stop_propagation();
                    this.discard_selected(section, window, cx);
                } else if k.key == "a"
                    && k.modifiers.control
                    && k.modifiers.number_of_modifiers() == 1
                {
                    cx.stop_propagation();
                    let keys = &this.sections[index(section)].keys;
                    let next = selection::select_all(&this.selection, section, keys);
                    this.select(next, cx);
                }
            }))
            .child(
                uniform_list(
                    SharedString::from(format!("{name}-files")),
                    view.rows.len(),
                    cx.processor(move |this, range: Range<usize>, _, cx| {
                        range
                            .filter_map(|ix| this.row(section, ix, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&view.scroll)
                .size_full(),
            )
            .vertical_scrollbar(&view.scroll);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(if total == Some(0) {
                div()
                    .px(px(12.))
                    .text_color(rgb(theme::META))
                    .child(match section {
                        Section::Unstaged => "没有未暂存的改动",
                        Section::Staged => "把要提交的文件放到这里：双击，或选中后按空格",
                    })
                    .into_any_element()
            } else {
                list.into_any_element()
            })
            .into_any_element()
    }

    fn row(&self, section: Section, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = &self.sections[index(section)];
        let row = view.rows.get(ix)?;
        let key = view.keys.get(ix)?.clone();
        let mark = view.marks.get(ix).copied().unwrap_or(Mark::None);
        let base = div()
            // 用路径认行：按下到松开之间刷新了，也不会点到新来的那一行
            .id(SharedString::from(key.clone()))
            .h(px(FILE_ROW_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(8. + row.depth as f32 * 12.))
            .pr(px(16.))
            .cursor_pointer()
            .map(|d| match mark {
                Mark::Selected => d.bg(rgba(theme::SELECTED_BG)),
                // 上层文件夹被选中：动作会连它一起动
                Mark::Covered => d.bg(rgba(theme::COVERED_BG)),
                // 竖条而不是整行底色：它没有被选中，按钮和 Delete 都不会动它
                Mark::Shown => d
                    .border_l_2()
                    .border_color(rgb(theme::ACCENT))
                    .pl(px(6. + row.depth as f32 * 12.))
                    .bg(rgba(theme::COVERED_BG))
                    .hover(|s| s.bg(rgba(theme::HOVER_BG))),
                Mark::None => d.hover(|s| s.bg(rgba(theme::HOVER_BG))),
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener({
                    let key = key.clone();
                    move |this, event: &MouseDownEvent, _, _| {
                        this.drag = (!event.modifiers.modified()).then(|| (section, key.clone()));
                    }
                }),
            )
            .on_mouse_move(cx.listener({
                let key = key.clone();
                move |this, event, _, cx| this.row_dragged(section, &key, event, cx)
            }))
            .on_click(cx.listener(move |this, event, window, cx| {
                this.row_clicked(section, key.clone(), event, window, cx);
            }));
        let name = div().min_w_0().truncate().child(row.name.clone());
        let menu = self.row_menu(section, view.keys.get(ix)?.clone(), cx);
        let row = match &row.kind {
            RowKind::Dir { open } => {
                let dir = row.path.clone();
                base.child(
                    div()
                        .id("toggle")
                        .flex_none()
                        .w(px(14.))
                        .text_color(rgb(theme::META))
                        .child(icon(
                            if *open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            },
                            11.,
                        ))
                        // 点行是选中，点箭头才是展开收起；连点两下箭头不能变成「双击暂存」
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_dir(section, dir.clone(), cx);
                        })),
                )
                .child(name.text_color(rgb(theme::META)))
            }
            RowKind::File { status } => {
                let counts = self
                    .loaded
                    .as_ref()
                    .and_then(|l| l.counts[index(section)].get(&row.path).copied());
                base.child(div().flex_none().w(px(14.)))
                    .when_some(status.as_deref(), |d, status| {
                        let (label, color) = status_style(status);
                        d.child(
                            div()
                                .flex_none()
                                .size(px(13.))
                                .rounded(px(2.))
                                .bg(rgb(color))
                                .text_color(rgb(theme::BG))
                                .text_size(px(10.))
                                .line_height(px(13.))
                                .font_weight(FontWeight::BOLD)
                                .text_center()
                                .child(label),
                        )
                    })
                    .child(name)
                    .when_some(counts, |d, (additions, deletions)| {
                        d.child(
                            div()
                                .ml_auto()
                                .flex_none()
                                .child(line_counts(additions, deletions)),
                        )
                    })
            }
        };
        Some(row.context_menu(menu).into_any_element())
    }
}

impl Render for LocalChanges {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.sync.busy();
        self.pane.update(cx, |pane, cx| pane.set_busy(busy, cx));
        let (notice, show_diff) = match self.conflict_notice(cx) {
            Some((notice, show_diff)) => (Some(notice), show_diff),
            None => (None, true),
        };
        let root = div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(theme::BG))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.drag = None),
            )
            // 拖到这一页外面再松开，也得结束拖动
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.drag = None),
            );
        let error = match (&self.write_error, &self.read_error) {
            (Some(e), _) => Some(format!("没有完成：{e}")),
            (None, Some(e)) => Some(format!("读取改动失败，列表可能不是最新的：{e}")),
            (None, None) => None,
        };
        let root = root.children(error.map(|text| {
            div()
                .flex_none()
                .flex()
                .items_start()
                .gap(px(8.))
                .px(px(8.))
                .py(px(4.))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .child(
                    div()
                        .id("changes-error")
                        .flex_1()
                        .min_w_0()
                        // 丢弃到一半失败时，「未处理」那段在最后，要看得见
                        .max_h(px(200.))
                        .overflow_y_scroll()
                        .text_color(rgb(theme::ERROR))
                        .child(text),
                )
                // 读取失败的那条不能关：列表可能是旧的，读成功了它自己会消失
                .when(self.write_error.is_some(), |d| {
                    d.child(
                        div()
                            .id("changes-error-close")
                            .flex_none()
                            .px(px(4.))
                            .cursor_pointer()
                            .text_color(rgb(theme::META))
                            .hover(|s| s.text_color(rgb(theme::FG)))
                            .child("关闭")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.write_error = None;
                                cx.notify();
                            })),
                    )
                })
        }));
        let Some(loaded) = &self.loaded else {
            return root.when(self.read_error.is_none(), |d| {
                d.child(note("正在读取工作区的改动…"))
            });
        };
        let commit = self.commit_panel(loaded, cx);
        let [unstaged, staged] = self.lists_split.panels();
        let lists = v_resizable("changes-lists")
            .with_state(&self.lists_split.state)
            .child(unstaged.child(self.section_list(Section::Unstaged, cx)))
            .child(staged.child(self.section_list(Section::Staged, cx)));
        root.child(
            div().flex_1().min_h_0().child(
                h_resizable("changes-main")
                    .with_state(&self.split.state)
                    .child(
                        self.split.panel(cx).child(
                            div()
                                .size_full()
                                .flex()
                                .flex_col()
                                .child(div().flex_1().min_h_0().child(lists))
                                .child(commit),
                        ),
                    )
                    .child(
                        resizable_panel().child(
                            div()
                                .size_full()
                                .flex()
                                .flex_col()
                                .children(notice)
                                // 没有 diff 时整块不画：只剩一排管不到任何东西的按钮
                                .when(show_diff, |d| {
                                    d.child(div().flex_1().min_h_0().child(self.pane.clone()))
                                }),
                        ),
                    ),
            ),
        )
    }
}

#[cfg(test)]
#[path = "local_changes_tests.rs"]
mod tests;
