//! 本地改动两个列表的选中逻辑。移植自 `src/engine/fileSelection.ts`，测试对应
//! `tests/vitest/fileSelection.test.ts` 与 `fileSelection.folder.test.ts`。

use std::collections::{HashMap, HashSet};

use jkk_core::engine::diff::{FileChange, StatusData};

use crate::commit::file_tree::{build_file_tree, TreeEntry, TreeNode};

/// 文件列表的两个区。两边的操作语义不同，选中不能跨区。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Unstaged,
    Staged,
}

impl Section {
    fn other(self) -> Self {
        match self {
            Section::Unstaged => Section::Staged,
            Section::Staged => Section::Unstaged,
        }
    }
}

/// 选中的行。
///
/// 文件行是文件路径，文件夹行是 `目录/`（[`dir_row_key`]）。动作要的是文件：
/// 落地前用 [`Changes::selected_files`] 展开，不要直接把 `rows` 交给 stage / discard。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    /// 选中所属的区；没选过任何东西时为 None
    pub section: Option<Section>,
    /// 顺序与列表显示顺序一致
    pub rows: Vec<String>,
    /// Shift 选一段的起点。Shift 不移动它，所以能连续调整范围
    pub anchor: Option<String>,
}

/// 一次暂存 / 取消暂存动了什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acted {
    pub section: Section,
    /// 动手时选中的行，文件夹要靠它认
    pub rows: Vec<String>,
    /// 实际交给 git 的文件。没有选中时点 Stage All，`rows` 是空的
    pub files: Vec<String>,
    /// 只动了文件里的一块：文件还在这一区的话，留着选中
    pub partial: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    Plain,
    /// 加选或去掉这一个
    Toggle,
    /// 从锚点选到这一个
    Range,
    /// 右键：点在已选中的项上时整片保持不变，免得选了五个却只动到一个
    Context,
}

/// 文件夹行的 key：目录路径加斜杠。git 报的文件路径不以斜杠结尾，不会撞。
pub fn dir_row_key(dir: &str) -> String {
    format!("{dir}/")
}

pub fn is_dir_row(key: &str) -> bool {
    key.ends_with('/')
}

/// 行 key 对应的路径：文件夹去掉末尾斜杠。
pub fn row_path(key: &str) -> &str {
    key.strip_suffix('/').unwrap_or(key)
}

/// 一个区的目录树，以及不管收没收起的全部行。状态刷新时建一次。
#[derive(Debug, Clone, Default)]
pub struct SectionTree {
    pub nodes: Vec<TreeNode>,
    rows: Vec<String>,
}

impl SectionTree {
    pub fn build(files: &[FileChange]) -> Self {
        let mut nodes = build_file_tree(files.iter().map(|f| TreeEntry {
            path: &f.path,
            status: Some(&f.status),
        }));
        // 建树会把反斜杠统一成正斜杠，而 stage / discard 要拿 git 报上来的那个写法
        let original: HashMap<String, &str> = files
            .iter()
            .filter(|f| f.path.contains('\\'))
            .map(|f| (f.path.replace('\\', "/"), f.path.as_str()))
            .collect();
        if !original.is_empty() {
            restore_paths(&mut nodes, &original);
        }
        let rows = row_keys(&nodes, &|_| true);
        SectionTree { nodes, rows }
    }

    /// 看得见的行，按显示顺序：文件夹在它的内容前面，收起的文件夹只有它自己那一行。
    pub fn visible_rows(&self, is_open: &dyn Fn(&str) -> bool) -> Vec<String> {
        row_keys(&self.nodes, is_open)
    }

    /// 本区全部文件，按显示顺序。
    pub fn files(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter(|r| !is_dir_row(r))
            .cloned()
            .collect()
    }

    /// 把行展开成文件：文件夹换成它下面的全部文件（含收起的子文件夹里的），去重，按显示顺序。
    pub fn expand(&self, keys: &[String]) -> Vec<String> {
        fn walk(
            nodes: &[TreeNode],
            inherited: bool,
            wanted: &HashSet<&str>,
            out: &mut Vec<String>,
        ) {
            for node in nodes {
                match node {
                    TreeNode::Dir { path, children, .. } => {
                        let picked = inherited || wanted.contains(dir_row_key(path).as_str());
                        walk(children, picked, wanted, out);
                    }
                    TreeNode::File { path, .. } => {
                        if inherited || wanted.contains(path.as_str()) {
                            out.push(path.clone());
                        }
                    }
                }
            }
        }
        let mut out = Vec::new();
        if !keys.is_empty() {
            let wanted = keys.iter().map(String::as_str).collect();
            walk(&self.nodes, false, &wanted, &mut out);
        }
        out
    }
}

fn restore_paths(nodes: &mut [TreeNode], original: &HashMap<String, &str>) {
    for node in nodes {
        match node {
            TreeNode::Dir { children, .. } => restore_paths(children, original),
            TreeNode::File { path, .. } => {
                if let Some(p) = original.get(path) {
                    *path = p.to_string();
                }
            }
        }
    }
}

fn row_keys(nodes: &[TreeNode], is_open: &dyn Fn(&str) -> bool) -> Vec<String> {
    fn walk(nodes: &[TreeNode], is_open: &dyn Fn(&str) -> bool, out: &mut Vec<String>) {
        for node in nodes {
            match node {
                TreeNode::File { path, .. } => out.push(path.clone()),
                TreeNode::Dir { path, children, .. } => {
                    out.push(dir_row_key(path));
                    if is_open(path) {
                        walk(children, is_open, out);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(nodes, is_open, &mut out);
    out
}

/// 右侧正在显示的那一项。`row` 是文件夹时不读 diff，只说明选中了什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Active {
    pub section: Section,
    pub row: String,
}

/// 两个区的树。
#[derive(Debug, Clone, Default)]
pub struct Changes {
    pub unstaged: SectionTree,
    pub staged: SectionTree,
}

impl Changes {
    pub fn build(status: &StatusData) -> Self {
        Changes {
            unstaged: SectionTree::build(&status.unstaged),
            staged: SectionTree::build(&status.staged),
        }
    }

    pub fn section(&self, section: Section) -> &SectionTree {
        match section {
            Section::Unstaged => &self.unstaged,
            Section::Staged => &self.staged,
        }
    }

    /// 选中落到动作上的文件。只在选中所属的区里展开：同一个文件夹两个区都可能有。
    pub fn selected_files(&self, selection: &Selection) -> Vec<String> {
        match selection.section {
            Some(section) => self.section(section).expand(&selection.rows),
            None => Vec::new(),
        }
    }

    /// 状态刷新后让选中与列表对齐。
    ///
    /// - 有的不见了：留下其余的
    /// - 全不见了、但有的跑到了另一个区（刚被暂存 / 取消暂存）：整批跟过去
    /// - 两边都没有了：清空
    pub fn reconcile(&self, selection: Selection) -> Selection {
        let Some(section) = selection.section.filter(|_| !selection.rows.is_empty()) else {
            return selection;
        };
        let own: HashSet<&str> = as_set(&self.section(section).rows);
        let Selection { rows, anchor, .. } = selection;
        let kept: Vec<String> = rows
            .iter()
            .filter(|r| own.contains(r.as_str()))
            .cloned()
            .collect();
        if kept.len() == rows.len() {
            return Selection {
                section: Some(section),
                rows,
                anchor,
            };
        }
        if !kept.is_empty() {
            return selected(section, kept, anchor);
        }
        let wanted = as_set(&rows);
        // 文件夹行不跟：另一个区的同名文件夹装的可能更多，跟过去就会动到用户没选过的文件
        let moved: Vec<String> = self
            .section(section.other())
            .rows
            .iter()
            .filter(|r| !is_dir_row(r) && wanted.contains(r.as_str()))
            .cloned()
            .collect();
        if moved.is_empty() {
            Selection::default()
        } else {
            selected(section.other(), moved, anchor)
        }
    }

    /// 在窗口里暂存 / 取消暂存成功之后的选中。
    ///
    /// 动过的那批清空，不跟到另一个区：跟过去的话，下一次点按钮就把刚做的整批撤了。
    /// 只有外部（终端里 `git add`）引起的移动才跟（[`Self::reconcile`]）。
    pub fn after_action(&self, current: Selection, acted: &Acted) -> Selection {
        if current.section != Some(acted.section) {
            return self.reconcile(current);
        }
        let still_here = |f: &String| self.section(acted.section).rows.contains(f);
        if acted.partial && acted.files.iter().any(still_here) {
            return self.reconcile(current);
        }
        // 结果回来之前可能又点过别的：只去掉动过的那些
        let mut done = as_set(&acted.rows);
        done.extend(acted.files.iter().map(String::as_str));
        let dirs: Vec<&str> = acted
            .rows
            .iter()
            .filter(|r| is_dir_row(r))
            .map(String::as_str)
            .collect();
        let touched = |row: &str| {
            done.contains(row) || {
                let plain = row.replace('\\', "/");
                dirs.iter().any(|dir| plain.starts_with(dir))
            }
        };
        let Selection {
            section,
            rows,
            anchor,
        } = current;
        let rows: Vec<String> = rows.into_iter().filter(|r| !touched(r)).collect();
        match section {
            Some(section) if !rows.is_empty() => self.reconcile(selected(section, rows, anchor)),
            _ => Selection::default(),
        }
    }

    /// 右侧显示哪一项：最后点的那个；没有选中时取第一个文件，先 Unstaged 后 Staged。
    /// 默认项只决定显示什么，不算选中。`selection` 要先对齐过（[`Self::reconcile`]）。
    pub fn active(&self, selection: &Selection) -> Option<Active> {
        if let (Some(section), Some(row)) = (selection.section, selection.rows.last()) {
            return Some(Active {
                section,
                row: row.clone(),
            });
        }
        [Section::Unstaged, Section::Staged]
            .into_iter()
            .find_map(|section| {
                let rows = &self.section(section).rows;
                let row = rows.iter().find(|r| !is_dir_row(r))?.clone();
                Some(Active { section, row })
            })
    }
}

impl Active {
    /// 只读显示的那一个文件：`<区>:<路径>`。文件夹没有可读的 diff。
    pub fn diff_scope(&self) -> Option<String> {
        if is_dir_row(&self.row) {
            return None;
        }
        let section = match self.section {
            Section::Unstaged => "unstaged",
            Section::Staged => "staged",
        };
        Some(format!("{section}:{}", self.row))
    }
}

fn as_set(rows: &[String]) -> HashSet<&str> {
    rows.iter().map(String::as_str).collect()
}

/// 锚点还在选中里就保留，否则取第一个。
fn selected(section: Section, rows: Vec<String>, anchor: Option<String>) -> Selection {
    let anchor = anchor
        .filter(|a| rows.contains(a))
        .or_else(|| rows.first().cloned());
    Selection {
        section: Some(section),
        rows,
        anchor,
    }
}

/// 一次点击之后的选中。`visible` 是该区看得见的行，顺序即显示顺序。
pub fn click(
    current: &Selection,
    section: Section,
    visible: &[String],
    row: &str,
    how: Click,
) -> Selection {
    // 跨区就整片重来：混在一起选出来的动作没法解释
    let same = current.section == Some(section);
    let prev: &[String] = if same { &current.rows } else { &[] };
    let anchor = current.anchor.as_deref().filter(|_| same);
    let only = || Selection {
        section: Some(section),
        rows: vec![row.to_string()],
        anchor: Some(row.to_string()),
    };
    match how {
        Click::Plain => only(),
        Click::Context if prev.iter().any(|r| r == row) => Selection {
            section: Some(section),
            rows: prev.to_vec(),
            anchor: Some(anchor.unwrap_or(row).to_string()),
        },
        Click::Context => only(),
        Click::Toggle => {
            let mut wanted = as_set(prev);
            if !wanted.remove(row) {
                wanted.insert(row);
            }
            Selection {
                section: Some(section),
                rows: visible
                    .iter()
                    .filter(|r| wanted.contains(r.as_str()))
                    .cloned()
                    .collect(),
                anchor: Some(row.to_string()),
            }
        }
        Click::Range => match anchor {
            Some(anchor) => range(section, visible, anchor, row),
            None => only(),
        },
    }
}

/// 从锚点到 `row` 的一段。Shift+单击和按住拖动共用。
///
/// 锚点不在列表里（拖到一半刷新了）时只选 `row`，并以它为新锚点。
pub fn range(section: Section, visible: &[String], anchor: &str, row: &str) -> Selection {
    let at = |key: &str| visible.iter().position(|r| r == key);
    let (Some(from), Some(to)) = (at(anchor), at(row)) else {
        return Selection {
            section: Some(section),
            rows: vec![row.to_string()],
            anchor: Some(row.to_string()),
        };
    };
    let (lo, hi) = (from.min(to), from.max(to));
    // 中间扫过的展开文件夹头不算：它一进选中，动作就覆盖整个文件夹，连没扫到的文件也算上。
    // 两个端点是用户点的，照算
    let rows = (lo..=hi)
        .filter(|&i| i == from || i == to || !is_expanded_dir_at(visible, i))
        .filter_map(|i| visible.get(i).cloned())
        .collect();
    Selection {
        section: Some(section),
        rows,
        anchor: Some(anchor.to_string()),
    }
}

/// Ctrl+A。本区为空时原样返回：不该把另一个区的选中清掉。
pub fn select_all(current: &Selection, section: Section, visible: &[String]) -> Selection {
    if visible.is_empty() {
        return current.clone();
    }
    let rows = (0..visible.len())
        .filter(|&i| !is_expanded_dir_at(visible, i))
        .filter_map(|i| visible.get(i).cloned())
        .collect();
    let anchor = current
        .anchor
        .clone()
        .filter(|_| current.section == Some(section));
    selected(section, rows, anchor)
}

/// 收起目录之后，看不见的行退出选中：否则用户以为没选的文件会被动作打到。
pub fn prune_hidden(current: &Selection, section: Section, visible: &[String]) -> Selection {
    if current.section != Some(section) {
        return current.clone();
    }
    let shown = as_set(visible);
    let rows: Vec<String> = current
        .rows
        .iter()
        .filter(|r| shown.contains(r.as_str()))
        .cloned()
        .collect();
    if rows.len() == current.rows.len() {
        return current.clone();
    }
    if rows.is_empty() {
        return Selection::default();
    }
    let anchor = current
        .anchor
        .clone()
        .filter(|a| shown.contains(a.as_str()))
        .or_else(|| rows.first().cloned());
    Selection {
        section: Some(section),
        rows,
        anchor,
    }
}

/// 一行该怎么标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    None,
    Selected,
    /// 自己没被选，但上层文件夹被选了，动作会连它一起动
    Covered,
    /// 没有选中任何行，右侧默认显示的是它。只是说明在看谁，动作不会动它
    Shown,
}

/// 没有选中时，标出右侧默认显示的那一行。它在收起的文件夹里时没有行可标。
pub fn mark_shown(marks: &mut [Mark], visible: &[String], row: &str) {
    let at = visible.iter().position(|key| key == row);
    if let Some(mark) = at.and_then(|ix| marks.get_mut(ix)) {
        *mark = Mark::Shown;
    }
}

/// 看得见的每一行的标记，与 `visible` 一一对应。
pub fn marks(visible: &[String], selected: &[String]) -> Vec<Mark> {
    let wanted = as_set(selected);
    let mut cover: Option<&str> = None;
    visible
        .iter()
        .map(|row| {
            // 文件行可能带反斜杠，文件夹行一律是正斜杠
            if cover.is_some_and(|dir| !row.replace('\\', "/").starts_with(dir)) {
                cover = None;
            }
            let picked = wanted.contains(row.as_str());
            let mark = match (picked, cover) {
                (true, _) => Mark::Selected,
                (false, Some(_)) => Mark::Covered,
                (false, None) => Mark::None,
            };
            if picked && cover.is_none() && is_dir_row(row) {
                cover = Some(row);
            }
            mark
        })
        .collect()
}

/// 第 `i` 行是不是展开着的文件夹：它下一行就是它的内容。
fn is_expanded_dir_at(rows: &[String], i: usize) -> bool {
    let (Some(key), Some(next)) = (rows.get(i), rows.get(i + 1)) else {
        return false;
    };
    // 文件行可能带反斜杠，文件夹行一律是正斜杠
    is_dir_row(key) && next.replace('\\', "/").starts_with(key.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Section::{Staged, Unstaged};

    fn v(rows: &[&str]) -> Vec<String> {
        rows.iter().map(|r| r.to_string()).collect()
    }

    fn sel(section: Section, rows: &[&str]) -> Selection {
        sel_from(section, rows, rows[0])
    }

    fn sel_from(section: Section, rows: &[&str], anchor: &str) -> Selection {
        Selection {
            section: Some(section),
            rows: v(rows),
            anchor: Some(anchor.to_string()),
        }
    }

    fn change(path: &str, status: &str) -> FileChange {
        FileChange {
            path: path.to_string(),
            status: status.to_string(),
            additions: 0,
            deletions: 0,
        }
    }

    fn changes(unstaged: &[&str], staged: &[&str]) -> Changes {
        let list = |paths: &[&str]| paths.iter().map(|p| change(p, "modified")).collect();
        Changes::build(&StatusData {
            unstaged: list(unstaged),
            staged: list(staged),
        })
    }

    fn files() -> Vec<String> {
        v(&["a.ts", "b.ts", "c.ts", "d.ts", "e.ts"])
    }

    fn hit(current: &Selection, row: &str, how: Click) -> Selection {
        click(current, Unstaged, &files(), row, how)
    }

    #[test]
    fn a_plain_click_selects_only_that_row() {
        assert_eq!(
            hit(&Selection::default(), "c.ts", Click::Plain),
            sel(Unstaged, &["c.ts"])
        );
        let many = sel(Unstaged, &["a.ts", "b.ts"]);
        assert_eq!(hit(&many, "d.ts", Click::Plain), sel(Unstaged, &["d.ts"]));
    }

    #[test]
    fn toggling_adds_and_removes_in_list_order() {
        let one = sel(Unstaged, &["c.ts"]);
        let two = hit(&one, "a.ts", Click::Toggle);
        assert_eq!(two.rows, v(&["a.ts", "c.ts"]));
        assert_eq!(hit(&two, "a.ts", Click::Toggle).rows, v(&["c.ts"]));
        assert!(hit(&one, "c.ts", Click::Toggle).rows.is_empty());
    }

    #[test]
    fn a_range_keeps_its_anchor_so_it_can_be_adjusted() {
        let start = sel(Unstaged, &["b.ts"]);
        let once = hit(&start, "d.ts", Click::Range);
        assert_eq!(once, sel_from(Unstaged, &["b.ts", "c.ts", "d.ts"], "b.ts"));
        assert_eq!(hit(&once, "c.ts", Click::Range).rows, v(&["b.ts", "c.ts"]));
        // 往回选也按列表顺序
        let back = hit(&sel(Unstaged, &["d.ts"]), "b.ts", Click::Range);
        assert_eq!(back, sel_from(Unstaged, &["b.ts", "c.ts", "d.ts"], "d.ts"));
        // 没有锚点时退化成单选
        assert_eq!(
            hit(&Selection::default(), "c.ts", Click::Range).rows,
            v(&["c.ts"])
        );
    }

    #[test]
    fn a_lost_anchor_starts_over_at_the_clicked_row() {
        assert_eq!(
            range(Staged, &files(), "gone.ts", "c.ts"),
            sel(Staged, &["c.ts"])
        );
    }

    #[test]
    fn clicking_the_other_section_drops_the_old_selection() {
        let prev = sel(Unstaged, &["a.ts", "b.ts"]);
        for how in [Click::Plain, Click::Toggle, Click::Range, Click::Context] {
            assert_eq!(
                click(&prev, Staged, &v(&["x.ts"]), "x.ts", how),
                sel(Staged, &["x.ts"]),
                "{how:?}"
            );
        }
    }

    #[test]
    fn a_context_click_keeps_a_selection_it_lands_on() {
        let prev = sel(Unstaged, &["a.ts", "b.ts"]);
        assert_eq!(hit(&prev, "b.ts", Click::Context), prev);
        assert_eq!(hit(&prev, "d.ts", Click::Context), sel(Unstaged, &["d.ts"]));
    }

    #[test]
    fn select_all_stays_in_its_section() {
        let all = select_all(&Selection::default(), Unstaged, &files());
        assert_eq!((all.rows, all.anchor.as_deref()), (files(), Some("a.ts")));
        let kept = select_all(&sel(Unstaged, &["c.ts"]), Unstaged, &files());
        assert_eq!(kept.anchor.as_deref(), Some("c.ts"));
        let moved = select_all(&sel(Staged, &["c.ts"]), Unstaged, &files());
        assert_eq!(moved.anchor.as_deref(), Some("a.ts"));
        let other = sel(Staged, &["s.ts"]);
        assert_eq!(select_all(&other, Unstaged, &[]), other);
    }

    #[test]
    fn a_selection_follows_files_to_the_other_section() {
        let c = changes(&["x"], &["a", "b", "c"]);
        let picked = sel(Unstaged, &["a", "b", "c"]);
        assert_eq!(c.reconcile(picked), sel(Staged, &["a", "b", "c"]));
        // 只有一部分过去了：按那个区的显示顺序，锚点没了就取第一个
        let part = sel_from(Unstaged, &["b", "a", "gone"], "gone");
        assert_eq!(c.reconcile(part), sel(Staged, &["a", "b"]));
        let back = changes(&["a"], &["b"]);
        assert_eq!(back.reconcile(sel(Staged, &["a"])), sel(Unstaged, &["a"]));
    }

    #[test]
    fn a_selection_keeps_what_is_left_and_clears_when_nothing_is() {
        let c = changes(&["u1"], &["x"]);
        assert_eq!(
            c.reconcile(sel_from(Staged, &["x", "y"], "y")),
            sel(Staged, &["x"])
        );
        assert_eq!(c.reconcile(sel(Staged, &["gone"])), Selection::default());
        assert_eq!(c.reconcile(Selection::default()), Selection::default());
        let same = sel(Unstaged, &["u1"]);
        assert_eq!(c.reconcile(same.clone()), same);
    }

    fn acted(rows: &[&str], files: &[&str]) -> Acted {
        let owned = |list: &[&str]| list.iter().map(|p| p.to_string()).collect();
        Acted {
            section: Unstaged,
            rows: owned(rows),
            files: owned(files),
            partial: false,
        }
    }

    #[test]
    fn staging_one_block_keeps_the_file_while_it_has_more() {
        let part = Acted {
            partial: true,
            ..acted(&["a"], &["a"])
        };
        // 还有别的块：接着看它
        let more = changes(&["a", "b"], &["a"]);
        let picked = sel(Unstaged, &["a"]);
        assert_eq!(more.after_action(picked.clone(), &part), picked);
        // 最后一块也进去了：去下一个文件，不跟到另一区
        let done = changes(&["b"], &["a"]);
        assert_eq!(done.after_action(picked, &part), Selection::default());
        // 一起选中的别的文件没动过，留着
        let part_only = Acted {
            rows: Vec::new(),
            ..part.clone()
        };
        let two = sel(Unstaged, &["b", "a"]);
        assert_eq!(done.after_action(two, &part_only).rows, v(&["b"]));
        // 没有选中、看的是默认第一个文件时，还是没有选中
        assert_eq!(
            more.after_action(Selection::default(), &part),
            Selection::default()
        );
    }

    #[test]
    fn staging_in_the_window_clears_the_selection_it_acted_on() {
        let c = changes(&["x"], &["a", "b"]);
        let picked = sel(Unstaged, &["a", "b"]);
        let acted = acted(&["a", "b"], &["a", "b"]);
        assert_eq!(c.after_action(picked.clone(), &acted), Selection::default());
        // 部分暂存过的文件两边都有，同样不留
        let both = changes(&["a"], &["a", "b"]);
        assert_eq!(both.after_action(picked, &acted), Selection::default());
        // 等结果的时候又选了别的：那是新的选中，照常对齐
        let newer = sel(Unstaged, &["x"]);
        assert_eq!(c.after_action(newer.clone(), &acted), newer);
        // 又点了刚动过的其中一个：也不跟过去
        assert_eq!(
            c.after_action(sel(Unstaged, &["a"]), &acted),
            Selection::default()
        );
        assert_eq!(
            c.after_action(sel(Unstaged, &["a", "x"]), &acted),
            sel(Unstaged, &["x"])
        );
        let folder = changes(&["x"], &["src/a.ts"]);
        assert_eq!(
            folder.after_action(
                sel(Unstaged, &["src/a.ts"]),
                &self::acted(&["src/"], &["src/a.ts"])
            ),
            Selection::default()
        );
        // 没有选中时点 Stage All，列表还没读回来就点了其中一个
        assert_eq!(
            c.after_action(sel(Unstaged, &["a"]), &self::acted(&[], &["a", "b"])),
            Selection::default()
        );
        // 动的是 Unstaged，Staged 里的选中不受影响
        let other = sel(Staged, &["a"]);
        assert_eq!(c.after_action(other.clone(), &acted), other);
    }

    #[test]
    fn a_folder_does_not_follow_to_the_other_section() {
        // 另一个区的同名文件夹可能装着用户没选过的文件
        let c = changes(&["b.txt"], &["src/a.ts", "src/b.ts", "c.txt"]);
        assert_eq!(c.reconcile(sel(Unstaged, &["src/"])), Selection::default());
        assert_eq!(
            c.reconcile(sel(Unstaged, &["src/", "c.txt"])),
            sel(Staged, &["c.txt"])
        );
        let left = changes(&["src/b.ts"], &["src/a.ts"]);
        let folder = sel(Unstaged, &["src/"]);
        assert_eq!(left.reconcile(folder.clone()), folder);
    }

    #[test]
    fn the_shown_file_is_the_last_clicked_or_the_first_listed() {
        let scope = |c: &Changes, s: Selection| {
            let s = c.reconcile(s);
            c.active(&s).and_then(|a| a.diff_scope())
        };
        let c = changes(&["src/a.ts", "b"], &["src/a.ts", "s"]);
        // 默认项跳过排在前面的文件夹行
        assert_eq!(
            scope(&c, Selection::default()).as_deref(),
            Some("unstaged:src/a.ts")
        );
        // 同一个文件两边都有：按选中所在的区
        assert_eq!(
            scope(&c, sel(Staged, &["src/a.ts"])).as_deref(),
            Some("staged:src/a.ts")
        );
        assert_eq!(
            scope(&c, sel(Unstaged, &["src/a.ts", "b"])).as_deref(),
            Some("unstaged:b")
        );
        assert_eq!(
            scope(&changes(&[], &["s"]), Selection::default()).as_deref(),
            Some("staged:s")
        );
        assert_eq!(
            scope(&changes(&["a:b"], &[]), Selection::default()).as_deref(),
            Some("unstaged:a:b")
        );
        // 刚被整份暂存：跟到 Staged
        assert_eq!(
            scope(&changes(&["b"], &["a"]), sel(Unstaged, &["a"])).as_deref(),
            Some("staged:a")
        );
        assert_eq!(scope(&changes(&[], &[]), Selection::default()), None);
        // 文件夹：是它，但没有 diff 可读
        let folder = sel(Unstaged, &["src/"]);
        assert_eq!(c.active(&folder).map(|a| a.row).as_deref(), Some("src/"));
        assert_eq!(scope(&c, folder), None);
    }

    #[test]
    fn conflicted_files_are_listed_first() {
        let c = Changes::build(&StatusData {
            unstaged: vec![change("plain", "modified"), change("z", "conflicted")],
            staged: vec![],
        });
        assert_eq!(c.unstaged.files(), v(&["z", "plain"]));
    }

    #[test]
    fn rows_put_a_folder_before_its_contents() {
        let c = changes(&["src/b.ts", "a.txt", "src/lib/x.ts"], &[]);
        assert_eq!(
            c.unstaged.visible_rows(&|_| true),
            v(&["src/", "src/lib/", "src/lib/x.ts", "src/b.ts", "a.txt"])
        );
        assert_eq!(
            c.unstaged.visible_rows(&|dir| dir != "src/lib"),
            v(&["src/", "src/lib/", "src/b.ts", "a.txt"])
        );
        assert_eq!(
            (row_path("src/lib/"), row_path("a.txt")),
            ("src/lib", "a.txt")
        );
    }

    #[test]
    fn a_selected_folder_means_every_file_under_it() {
        let c = changes(&["src/lib/x.ts", "src/b.ts", "a.txt"], &["src/b.ts"]);
        let files = |section, rows: &[&str]| c.selected_files(&sel(section, rows));
        assert_eq!(files(Unstaged, &["src/"]), v(&["src/lib/x.ts", "src/b.ts"]));
        // 文件夹和它里面的文件同时选中：不重复
        assert_eq!(
            files(Unstaged, &["src/b.ts", "src/"]),
            v(&["src/lib/x.ts", "src/b.ts"])
        );
        assert_eq!(
            files(Unstaged, &["a.txt", "src/b.ts"]),
            v(&["src/b.ts", "a.txt"])
        );
        // 只展开本区的
        assert_eq!(files(Staged, &["src/"]), v(&["src/b.ts"]));
        // 已经不在了：空，不能退回到别的文件
        assert!(files(Unstaged, &["gone/"]).is_empty());
        assert!(c.selected_files(&Selection::default()).is_empty());
    }

    #[test]
    fn backslash_paths_come_back_as_git_reported_them() {
        let c = changes(&["src\\a.ts", "b.txt"], &[]);
        assert_eq!(
            c.unstaged.visible_rows(&|_| true),
            v(&["src/", "src\\a.ts", "b.txt"])
        );
        assert_eq!(
            c.selected_files(&sel(Unstaged, &["src/"])),
            v(&["src\\a.ts"])
        );
    }

    #[test]
    fn ranges_skip_open_folder_headers_they_pass_over() {
        // 不跳过的话，动作会覆盖整个文件夹，包括没扫到的文件
        let c = changes(&["lib/y.ts", "src/x.ts", "src/z.ts", "a.txt"], &[]);
        let rows = c.unstaged.visible_rows(&|_| true);
        assert_eq!(
            range(Unstaged, &rows, "src/x.ts", "lib/y.ts").rows,
            v(&["lib/y.ts", "src/x.ts"])
        );
        // 端点是用户点的，算
        assert_eq!(
            range(Unstaged, &rows, "a.txt", "src/").rows,
            v(&["src/", "src/x.ts", "src/z.ts", "a.txt"])
        );
        assert_eq!(
            select_all(&Selection::default(), Unstaged, &rows).rows,
            v(&["lib/y.ts", "src/x.ts", "src/z.ts", "a.txt"])
        );
        // 收起的文件夹代表它的全部内容，算
        let closed = c.unstaged.visible_rows(&|dir| dir != "src");
        assert_eq!(
            range(Unstaged, &closed, "lib/y.ts", "a.txt").rows,
            v(&["lib/y.ts", "src/", "a.txt"])
        );
        assert_eq!(
            select_all(&Selection::default(), Unstaged, &closed).rows,
            v(&["lib/y.ts", "src/", "a.txt"])
        );
        let bs = changes(&["src\\x.ts", "a.txt", "lib\\y.ts"], &[]);
        let rows = bs.unstaged.visible_rows(&|_| true);
        assert_eq!(
            range(Unstaged, &rows, "lib\\y.ts", "a.txt").rows,
            v(&["lib\\y.ts", "src\\x.ts", "a.txt"])
        );
    }

    #[test]
    fn rows_under_a_selected_folder_are_marked_as_covered() {
        use Mark::{Covered, None, Selected};
        let c = changes(&["src/lib/x.ts", "src/b.ts", "srcs/c.ts", "a.txt"], &[]);
        let rows = c.unstaged.visible_rows(&|_| true);
        assert_eq!(
            rows,
            v(&[
                "src/",
                "src/lib/",
                "src/lib/x.ts",
                "src/b.ts",
                "srcs/",
                "srcs/c.ts",
                "a.txt"
            ])
        );
        // 名字只是开头相同的文件夹不算在里面
        assert_eq!(
            marks(&rows, &v(&["src/", "src/b.ts"])),
            [Selected, Covered, Covered, Selected, None, None, None]
        );
        // 里层的文件夹也被选了，外层盖住的范围不能提前结束
        assert_eq!(
            marks(&rows, &v(&["src/", "src/lib/"])),
            [Selected, Selected, Covered, Covered, None, None, None]
        );
        assert_eq!(marks(&rows, &[]), [None; 7]);
    }

    #[test]
    fn collapsing_a_folder_drops_what_it_hides_from_the_selection() {
        let c = changes(&["src/a.ts", "b.txt"], &[]);
        let closed = c.unstaged.visible_rows(&|_| false);
        let picked = sel(Unstaged, &["src/a.ts", "b.txt"]);
        assert_eq!(
            prune_hidden(&picked, Unstaged, &closed),
            sel(Unstaged, &["b.txt"])
        );
        assert_eq!(
            prune_hidden(&sel(Unstaged, &["src/a.ts"]), Unstaged, &closed),
            Selection::default()
        );
        // 文件夹自己那一行还看得见，选着它就是要动它下面的全部文件
        let folder = sel(Unstaged, &["src/"]);
        assert_eq!(prune_hidden(&folder, Unstaged, &closed), folder);
        // 收起的是另一个区的目录
        let other = sel(Staged, &["src/a.ts"]);
        assert_eq!(prune_hidden(&other, Unstaged, &closed), other);
    }

    /// 处理完一个冲突后选中清空，右侧换成下一个文件：左边得看得出是哪一个。
    #[test]
    fn the_file_shown_by_default_is_marked_but_not_selected() {
        let visible: Vec<String> = ["src/", "src/a", "b"].map(String::from).into();
        let mut m = marks(&visible, &[]);
        mark_shown(&mut m, &visible, "src/a");
        assert_eq!(m, [Mark::None, Mark::Shown, Mark::None]);
        let mut m = marks(&visible, &[]);
        mark_shown(&mut m, &visible, "hidden/c");
        assert_eq!(m, [Mark::None; 3]);
    }
}
