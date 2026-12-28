//! 提交详情的「文件树」页：这个提交时仓库里的全部文件，和选中文件当时的完整内容。只读。
//! 对应 Tauri 版 `CommitDetailView` 的 File Tree 标签页和 `FileContentView`。

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable, ResizableState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::*;
use jkk_core::engine::tree::{self, BlobContent};
use jkk_view::commit::content::{describe, Content};
use jkk_view::commit::file_tree::{
    build_file_tree, open_ancestors, visible_rows, RowKind, TreeEntry, TreeNode, TreeRow,
};
use jkk_view::history::target_for_commit;

use crate::detail::{file_row, note, FILES_WIDTH};
use crate::file_menu::{FileAsk, FileMenu, Tools};
use crate::theme;

enum Files {
    /// 还没切到这一页，或刚换了提交
    Unread,
    Loading,
    Failed(String),
    Ready {
        count: usize,
        truncated: bool,
    },
}

enum Shown {
    Note(SharedString),
    Text {
        /// 「1.2 KB，40 行」
        meta: String,
        text: SharedString,
        /// 建控件要用窗口，读完那一刻手里没有，留到画的时候建
        editor: Option<Entity<EditorState>>,
    },
}

pub struct Browser {
    repo: String,
    rev: String,
    files: Files,
    tree: Vec<TreeNode>,
    rows: Rc<Vec<TreeRow>>,
    /// 用户展开过的目录。换提交后留着，好在两个提交之间比同一处
    open: HashMap<String, bool>,
    picked: Option<String>,
    shown: Shown,
    pub stacked: bool,
    split: Entity<ResizableState>,
    stack: Entity<ResizableState>,
    scroll: UniformListScrollHandle,
    list_task: Option<Task<()>>,
    blob_task: Option<Task<()>>,
}

impl Browser {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let [split, stack] = [(), ()].map(|()| cx.new(|_| ResizableState::default()));
        Browser {
            repo: String::new(),
            rev: String::new(),
            files: Files::Unread,
            tree: Vec::new(),
            rows: Rc::default(),
            open: HashMap::new(),
            picked: None,
            shown: Shown::Note("选择一个文件".into()),
            stacked: false,
            split,
            stack,
            scroll: UniformListScrollHandle::new(),
            list_task: None,
            blob_task: None,
        }
    }

    /// 换提交。先不读：多数人不看这一页，不该每点一个提交都把整棵树读一遍。
    pub fn set_commit(&mut self, repo: String, rev: String, cx: &mut Context<Self>) {
        if self.repo != repo {
            self.open.clear();
            self.picked = None;
        }
        self.repo = repo;
        self.rev = rev;
        self.files = Files::Unread;
        self.tree = Vec::new();
        self.rows = Rc::default();
        self.shown = Shown::Note("".into());
        self.list_task = None;
        self.blob_task = None;
        cx.notify();
    }

    /// 这一页要显示了。`file` 是「改动」页正看的文件，接着看它。
    pub fn show(&mut self, file: Option<String>, cx: &mut Context<Self>) {
        let changed = file.is_some() && file != self.picked;
        if changed {
            self.picked = file;
        }
        match self.files {
            Files::Unread | Files::Failed(_) => self.read_files(cx),
            Files::Ready { .. } if changed => self.reveal_picked(cx),
            _ => {}
        }
    }

    /// 正看哪个文件，和它的说明，给测试看。
    #[cfg(test)]
    pub fn seen(&self) -> (String, String) {
        let what = match &self.shown {
            Shown::Note(n) => n.to_string(),
            Shown::Text { meta, .. } => meta.clone(),
        };
        (self.picked.clone().unwrap_or_default(), what)
    }

    fn read_files(&mut self, cx: &mut Context<Self>) {
        self.files = Files::Loading;
        let (repo, rev) = (self.repo.clone(), self.rev.clone());
        let work = cx.background_executor().spawn(async move {
            let listing = tree::list_tree(&repo, &rev).map_err(|e| e.message)?;
            let entries = listing.paths.iter();
            let nodes = build_file_tree(entries.map(|path| TreeEntry { path, status: None }));
            Ok::<_, String>((nodes, listing.paths.len(), listing.truncated))
        });
        self.list_task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((tree, count, truncated)) => {
                        this.tree = tree;
                        this.files = Files::Ready { count, truncated };
                        this.reveal_picked(cx);
                    }
                    Err(e) => this.files = Files::Failed(e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// 展开到选中的文件那一层，滚过去，读它。
    fn reveal_picked(&mut self, cx: &mut Context<Self>) {
        for dir in self.picked.iter().flat_map(|p| open_ancestors(p)) {
            self.open.insert(dir, true);
        }
        self.rebuild_rows();
        let at = self
            .rows
            .iter()
            .position(|r| Some(&r.path) == self.picked.as_ref());
        match at {
            Some(ix) => {
                self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
                self.read_blob(cx);
            }
            // 这个提交里没有它：还没加进来，或者就是在这里删掉的
            None if self.picked.is_some() => {
                self.blob_task = None;
                self.shown = Shown::Note("刚才看的文件不在这个提交里".into());
            }
            None => self.shown = Shown::Note("选择一个文件".into()),
        }
        cx.notify();
    }

    fn rebuild_rows(&mut self) {
        let open = &self.open;
        // 整个仓库的文件可能上万个，默认收起
        self.rows = Rc::new(visible_rows(&self.tree, &|dir| {
            open.get(dir).copied().unwrap_or(false)
        }));
    }

    fn click(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix) else { return };
        let path = row.path.clone();
        match row.kind {
            RowKind::Dir { open } => {
                self.open.insert(path, !open);
                self.rebuild_rows();
            }
            RowKind::File { .. } if self.picked.as_ref() != Some(&path) => {
                self.picked = Some(path);
                self.read_blob(cx);
            }
            RowKind::File { .. } => {}
        }
        cx.notify();
    }

    fn read_blob(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.picked.clone() else {
            return;
        };
        let (repo, rev) = (self.repo.clone(), self.rev.clone());
        let work = cx.background_executor().spawn(async move {
            tree::read_blob(&repo, &rev, &file)
                .map(|b: BlobContent| describe(b.text, b.size, b.truncated))
        });
        self.shown = Shown::Note("读取中…".into());
        // 换文件时旧任务被替换、随即取消，晚到的旧内容写不回来
        self.blob_task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.shown = match result {
                    Ok(Content::Note(n)) => Shown::Note(n.into()),
                    Ok(Content::Text { text, meta }) => Shown::Text {
                        meta,
                        text: text.into(),
                        editor: None,
                    },
                    Err(e) => Shown::Note(format!("读取文件失败：{}", e.message).into()),
                };
                cx.notify();
            });
        }));
    }

    fn row(&self, ix: usize, row: &TreeRow, cx: &mut Context<Self>) -> AnyElement {
        let on = self.picked.as_deref() == Some(row.path.as_str());
        let el =
            file_row(ix, row, on).on_click(cx.listener(move |this, _, _, cx| this.click(ix, cx)));
        if matches!(row.kind, RowKind::Dir { .. }) {
            return el.into_any_element();
        }
        let (path, rev, this) = (row.path.clone(), self.rev.clone(), cx.weak_entity());
        el.context_menu(move |menu, window, cx| {
            let (copied, this) = (path.clone(), this.clone());
            let shared = FileMenu {
                path: path.clone(),
                // 列出来的都在这个提交里，不会是删除
                history: Some(Ok(target_for_commit(&path, &rev, false))),
                tools: Tools::None,
            };
            let menu = shared.fill(menu, window, cx, move |ask, cx| {
                let _ = this.update(cx, |_, cx| cx.emit(ask));
            });
            menu.item(PopupMenuItem::new("复制路径").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
            }))
        })
        .into_any_element()
    }

    fn content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (meta, editor) = match &mut self.shown {
            Shown::Note(n) => return note(n.clone()),
            Shown::Text { meta, text, editor } => {
                let editor = editor.get_or_insert_with(|| {
                    let text = std::mem::take(text);
                    cx.new(|cx| {
                        EditorState::new(window, cx)
                            .line_number(true)
                            .soft_wrap(false)
                            .folding(false)
                            .indent_guides(false)
                            .default_value(text)
                    })
                });
                (meta.clone(), editor.clone())
            }
        };
        div()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(12.))
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(11.))
                    .text_color(rgb(theme::META))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.picked.clone().unwrap_or_default()),
                    )
                    .child(div().flex_none().child(meta)),
            )
            .child(
                div().flex_1().min_h_0().child(
                    Editor::new(&editor)
                        .readonly(true)
                        .appearance(false)
                        .small()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(12.))
                        .h(relative(1.)),
                ),
            )
            .into_any_element()
    }
}

impl EventEmitter<FileAsk> for Browser {}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = match &self.files {
            Files::Unread | Files::Loading => {
                return note("正在读取这个提交的文件…");
            }
            Files::Failed(e) => return note(format!("读取文件列表失败：{e}")),
            Files::Ready { count: 0, .. } => return note("这个提交里没有文件"),
            Files::Ready { count, truncated } if *truncated => {
                format!("文件太多，只列了前 {count} 个")
            }
            Files::Ready { count, .. } => format!("共 {count} 个文件"),
        };
        let list = uniform_list(
            "all-files",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                let rows = this.rows.clone();
                range
                    .filter_map(|ix| Some(this.row(ix, rows.get(ix)?, cx)))
                    .collect::<Vec<_>>()
            }),
        );
        let files = div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(11.))
                    .text_color(rgb(theme::META))
                    .child(label),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list.track_scroll(&self.scroll).size_full())
                    .vertical_scrollbar(&self.scroll),
            );
        let content = resizable_panel().child(self.content(window, cx));
        let (split, size, range) = if self.stacked {
            let split = v_resizable("all-files-stacked").with_state(&self.stack);
            (split, 180., px(60.)..px(600.))
        } else {
            let split = h_resizable("all-files-split").with_state(&self.split);
            (split, FILES_WIDTH, px(160.)..px(900.))
        };
        let panel = resizable_panel().size(px(size)).size_range(range).fixed();
        div()
            .size_full()
            .child(split.child(panel.child(files)).child(content))
            .into_any_element()
    }
}
