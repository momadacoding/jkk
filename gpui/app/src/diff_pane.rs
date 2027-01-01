//! 显示一个文件的 diff：开关工具栏 + `Diff` 控件。提交详情和本地改动共用。
//!
//! 面板不管内容从哪来：调用方给一个在后台线程里跑的读取函数。

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::diff::{Diff, DiffLinePosition, DiffMode, DiffSide, DiffState};
use gpui_kit::component::input::Copy as CopyText;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jkk_core::engine::diff::DiffHunk;
use jkk_core::engine::stage_block::Sides;
use jkk_view::diff::blocks::Block;
use jkk_view::diff::invisible::Marks;
use jkk_view::diff::position::{nearest, top_row, Row};
use jkk_view::diff::prefs::DiffPrefs;

use crate::block_button::{markers, BlockButtons};
use crate::detail::note;
use crate::prepare::Prepared;
use crate::{prefs_file, theme};

/// diff 的开关。全窗口一份，改了就存盘；要跟着变的地方各自 observe。
pub struct PrefsStore {
    prefs: DiffPrefs,
    path: Option<PathBuf>,
}

impl PrefsStore {
    pub fn load() -> Self {
        let path = prefs_file::path();
        PrefsStore {
            prefs: prefs_file::load(path.as_deref()),
            path,
        }
    }

    pub fn get(&self) -> DiffPrefs {
        self.prefs
    }

    fn set(&mut self, prefs: DiffPrefs, cx: &mut Context<Self>) {
        self.prefs = prefs;
        prefs_file::save(self.path.as_deref(), prefs);
        cx.notify();
    }
}

enum Pane {
    Note(SharedString),
    Diff {
        state: Entity<DiffState>,
        patch: String,
        rows: Vec<Row>,
        /// 标了不可见字符时用的符号，复制时还原
        marks: Option<Marks>,
        blocks: Rc<Vec<Block>>,
        sides: Option<Sides>,
    },
}

/// 这一个文件怎么显示。
#[derive(Default, Clone)]
pub struct Shown {
    /// 在 diff 上方写出文件名
    pub header: bool,
    /// 工具栏下面的一行说明
    pub notice: Option<SharedString>,
    /// 每一块上的按钮写什么；不能分块操作的地方为 None
    pub block: Option<&'static str>,
}

/// 按了某一块上的按钮。`key` 是那时显示的文件。
pub struct BlockClicked {
    pub key: String,
    pub hunk: DiffHunk,
    pub sides: Sides,
}

impl EventEmitter<BlockClicked> for DiffPane {}

pub struct DiffPane {
    prefs: Entity<PrefsStore>,
    pane: Pane,
    /// `pane` 里是哪个文件。同一个文件重新准备时先留着旧的，免得每按一个开关闪一下
    key: Option<String>,
    shown: Shown,
    /// 正在写暂存区，块上的按钮先不能点
    busy: bool,
    /// 正在重读，块可能已经不是显示的那样了
    stale: bool,
    /// 这个文件没读出来，再点一次要重读
    pub failed: bool,
    /// 换文件时旧任务被替换、随即取消，晚到的旧结果写不回来
    task: Option<Task<()>>,
}

impl DiffPane {
    pub fn new(prefs: Entity<PrefsStore>, cx: &mut Context<Self>) -> Self {
        cx.observe(&prefs, |this: &mut Self, store, cx| {
            let mode = diff_mode(&store.read(cx).get());
            if let Pane::Diff { state, .. } = &this.pane {
                state.update(cx, |state, cx| {
                    if state.mode() != mode {
                        state.set_mode(mode, cx);
                    }
                });
            }
            cx.notify();
        })
        .detach();
        DiffPane {
            prefs,
            pane: Pane::Note("".into()),
            key: None,
            shown: Shown::default(),
            busy: false,
            stale: false,
            failed: false,
            task: None,
        }
    }

    pub fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        if busy != self.busy {
            self.busy = busy;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn set_prefs(&mut self, prefs: DiffPrefs, cx: &mut Context<Self>) {
        self.prefs.update(cx, |store, cx| store.set(prefs, cx));
    }

    /// 显示着的内容：说明的文字，或者 patch。给测试用。
    #[cfg(test)]
    pub fn text(&self) -> String {
        let notice = self.shown.notice.clone().unwrap_or_default();
        match &self.pane {
            Pane::Note(n) => format!("{notice}{n}"),
            Pane::Diff { patch, .. } => format!("{notice}{patch}"),
        }
    }

    /// 正显示的这些块，给测试用。
    #[cfg(test)]
    pub fn blocks(&self) -> &[Block] {
        match &self.pane {
            Pane::Diff { blocks, .. } if self.shown.block.is_some() => blocks,
            _ => &[],
        }
    }

    pub fn click_block(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Pane::Diff {
            blocks,
            sides: Some(sides),
            ..
        } = &self.pane
        else {
            return;
        };
        let Some(key) = self.key.as_ref().filter(|_| !self.stale) else {
            return;
        };
        if let Some(block) = blocks.get(ix) {
            cx.emit(BlockClicked {
                key: key.clone(),
                hunk: block.hunk.clone(),
                sides: sides.clone(),
            });
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.note("", cx);
    }

    /// 没有 diff 可显示，说明原因。
    pub fn note(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.task = None;
        self.pane = Pane::Note(message.into());
        self.key = None;
        self.shown = Shown::default();
        self.failed = false;
        cx.notify();
    }

    /// 准备并显示一个文件。`key` 相同时，新的准备好之前先留着旧的，并停在原来那一行。
    ///
    /// `read` 在后台跑：转 patch 和解析上万行的文件会卡住界面。
    pub fn show(
        &mut self,
        key: String,
        shown: Shown,
        read: impl FnOnce(&DiffPrefs) -> Result<Prepared, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        // 没读出来的再读时，也要看得出正在读
        if std::mem::take(&mut self.failed) || self.key.as_ref() != Some(&key) {
            self.pane = Pane::Note("正在读取这个文件的改动…".into());
            self.key = Some(key);
        }
        self.shown = shown;
        self.stale = true;
        let prefs = self.prefs.read(cx).get();
        let work = cx.background_executor().spawn(async move { read(&prefs) });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.install(result, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn install(&mut self, result: Result<Prepared, String>, cx: &mut Context<Self>) {
        self.stale = false;
        self.failed = result.is_err();
        // 换过文件的话 `pane` 已经是「正在读取」，走到这里的一定是同一个文件
        if let (
            Ok(Prepared::Files {
                patch: new,
                blocks: now,
                sides: at,
                ..
            }),
            Pane::Diff {
                patch,
                blocks,
                sides,
                ..
            },
        ) = (&result, &mut self.pane)
        {
            if new == patch {
                // 显示的没变，没显示出来的可能变了
                *blocks = Rc::new(now.clone());
                *sides = at.clone();
                return;
            }
        }
        self.pane = match result {
            Ok(Prepared::Note(note)) => Pane::Note(note.into()),
            Ok(Prepared::Files {
                files,
                patch,
                rows,
                marks,
                blocks,
                sides,
            }) => {
                let at = match &self.pane {
                    Pane::Diff { state, rows, .. } => reading_position(state.read(cx), rows),
                    Pane::Note(_) => None,
                };
                // 准备期间可能又切了分栏，按现在的来
                let mode = diff_mode(&self.prefs.read(cx).get());
                let state = cx.new(|cx| {
                    // 上下文多少由引擎决定，控件不再折叠
                    let mut state = DiffState::new(files, cx).with_context_lines(None);
                    // 每设一项控件都要把所有行重排一遍，合栏本来就是默认值
                    if mode != state.mode() {
                        state = state.with_mode(mode);
                    }
                    if let Some(at) = at {
                        scroll_near(&mut state, &rows, at, cx);
                    }
                    state
                });
                Pane::Diff {
                    state,
                    patch,
                    rows,
                    marks,
                    blocks: Rc::new(blocks),
                    sides,
                }
            }
            Err(e) => Pane::Note(format!("读取改动失败：{e}").into()),
        };
    }

    /// diff 顶上那行的行号，证明真的滚动了
    #[cfg(feature = "scroll-bench")]
    pub fn top_line(&self, cx: &App) -> Option<u32> {
        match &self.pane {
            Pane::Diff { state, .. } => {
                let state = state.read(cx);
                [DiffSide::Original, DiffSide::Modified]
                    .into_iter()
                    .find_map(|side| state.top_visible_line(side))
                    .and_then(|p| u32::try_from(p.line()).ok())
            }
            _ => None,
        }
    }
}

impl Render for DiffPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wrap = self.prefs.read(cx).get().wrap;
        let body = match &self.pane {
            Pane::Note(n) => note(n.clone()),
            Pane::Diff {
                state,
                marks,
                blocks,
                sides,
                ..
            } => {
                let path = state.read(cx).files().first().map(|f| f.path().clone());
                let diff = Diff::new(state)
                    .header_visible(self.shown.header)
                    .soft_wrap(wrap)
                    .size_full()
                    .when_some(
                        self.shown.block.filter(|_| sides.is_some()).zip(path),
                        |diff, (label, path)| {
                            let pane = cx.weak_entity();
                            let buttons = BlockButtons {
                                label,
                                off: self.busy || self.stale,
                                on_click: Rc::new(move |ix, _, cx| {
                                    let _ = pane.update(cx, |pane, cx| pane.click_block(ix, cx));
                                }),
                            };
                            let blocks = blocks.clone();
                            diff.gutter_markers(markers(&path, &blocks))
                                .render_gutter_marker(move |m, _, _| buttons.render(m, &blocks))
                        },
                    );
                div()
                    .size_full()
                    // 画出来的符号不能进剪贴板：赶在控件自己的复制之前，还原后再写
                    .when_some(*marks, |d, marks| {
                        let state = state.clone();
                        d.capture_action(move |_: &CopyText, _, cx| {
                            let text = state.read(cx).selected_text(cx);
                            if text.is_empty() {
                                cx.propagate();
                            } else {
                                cx.stop_propagation();
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    marks.restore(&text),
                                ));
                            }
                        })
                    })
                    .child(diff)
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(toolbar(&self.prefs, cx))
            .children(self.shown.notice.clone().map(note))
            .child(div().flex_1().min_h_0().child(body))
    }
}

/// 一排开关，与 Tauri 版 `DiffToolbar` 相同；那边是图标，这里用文字。
pub fn toolbar(store: &Entity<PrefsStore>, cx: &App) -> impl IntoElement {
    let p = store.read(cx).get();
    let context = |n: Option<u32>| n.map(|context_lines| DiffPrefs { context_lines, ..p });
    let separator = || div().w(px(1.)).h(px(14.)).mx(px(3.)).bg(rgb(theme::BORDER));
    let tools = [
        Tool {
            id: "diff-eol",
            label: "EOL",
            tip: "忽略换行符改动（CRLF / LF）".into(),
            on: p.ignore_eol,
            next: Some(DiffPrefs {
                ignore_eol: !p.ignore_eol,
                ..p
            }),
        },
        Tool {
            id: "diff-whitespace",
            label: "空白",
            tip: "忽略空白改动".into(),
            on: p.ignore_whitespace,
            next: Some(DiffPrefs {
                ignore_whitespace: !p.ignore_whitespace,
                ..p
            }),
        },
        Tool {
            id: "diff-invisibles",
            label: "¶",
            tip: "显示空格、制表符和行尾 CR".into(),
            on: p.show_invisibles,
            next: Some(DiffPrefs {
                show_invisibles: !p.show_invisibles,
                ..p
            }),
        },
        Tool {
            id: "diff-wrap",
            label: "换行",
            tip: "自动换行".into(),
            on: p.wrap,
            next: Some(DiffPrefs { wrap: !p.wrap, ..p }),
        },
    ];
    let less = Tool {
        id: "diff-less",
        label: "−",
        tip: format!("减少上下文（当前 {} 行）", p.context_lines).into(),
        on: false,
        next: context(p.less_context()),
    };
    let more = Tool {
        id: "diff-more",
        label: "+",
        tip: format!("增加上下文（当前 {} 行）", p.context_lines).into(),
        on: false,
        next: context(p.more_context()),
    };
    let full = Tool {
        id: "diff-full",
        label: "整个文件",
        tip: "显示整个文件".into(),
        on: p.full_file,
        next: Some(DiffPrefs {
            full_file: !p.full_file,
            ..p
        }),
    };
    let split = Tool {
        id: "diff-split",
        label: "分栏",
        tip: "左右分栏".into(),
        on: p.split,
        next: Some(DiffPrefs {
            split: !p.split,
            ..p
        }),
    };
    let count = if p.full_file {
        "全部".to_string()
    } else {
        p.context_lines.to_string()
    };
    let buttons: Vec<_> = tools.into_iter().map(|t| tool_button(t, store)).collect();
    div()
        .flex_none()
        .w_full()
        .flex()
        .items_center()
        .justify_end()
        .gap(px(2.))
        .px(px(6.))
        .py(px(3.))
        .overflow_hidden()
        .border_b_1()
        .border_color(rgb(theme::BORDER))
        .text_size(px(11.))
        .children(buttons)
        .child(separator())
        .child(tool_button(less, store))
        .child(
            div()
                .min_w(px(24.))
                .text_center()
                .text_color(rgb(theme::META))
                .child(count),
        )
        .child(tool_button(more, store))
        .child(tool_button(full, store))
        .child(separator())
        .child(tool_button(split, store))
}

fn tool_button(tool: Tool, store: &Entity<PrefsStore>) -> AnyElement {
    let tip = tool.tip;
    let store = store.clone();
    div()
        .id(tool.id)
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(3.))
        .map(|d| match (tool.next.is_some(), tool.on) {
            (false, _) => d.text_color(rgb(theme::DISABLED)),
            (_, true) => d.bg(rgba(theme::SELECTED_BG)).text_color(rgb(theme::FG)),
            (_, false) => d.text_color(rgb(theme::MID)),
        })
        .child(tool.label)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .when_some(tool.next, |d, next| {
            d.cursor_pointer()
                .when(!tool.on, |d| d.hover(|s| s.bg(rgba(theme::HOVER_BG))))
                .on_click(move |_, _, cx| store.update(cx, |store, cx| store.set(next, cx)))
        })
        .into_any_element()
}

/// 工具栏上的一个按钮；`next` 是按下后的开关，为 None 时按钮禁用。
struct Tool {
    id: &'static str,
    label: &'static str,
    tip: SharedString,
    on: bool,
    next: Option<DiffPrefs>,
}

fn diff_mode(prefs: &DiffPrefs) -> DiffMode {
    if prefs.split {
        DiffMode::Split
    } else {
        DiffMode::Unified
    }
}

/// 视口顶上的那一行；还停在最上面时为 None，重新准备后也该停在最上面。
fn reading_position(state: &DiffState, rows: &[Row]) -> Option<Row> {
    let line = |side| {
        state
            .top_visible_line(side)
            .and_then(|p| u32::try_from(p.line()).ok())
    };
    top_row(rows, line(DiffSide::Original), line(DiffSide::Modified))
}

/// 滚到原来那一行；收窄上下文后它可能不在了，就找离得最近的。
fn scroll_near(state: &mut DiffState, rows: &[Row], at: Row, cx: &mut Context<DiffState>) {
    let Some(path) = state.files().first().map(|f| f.path().clone()) else {
        return;
    };
    let position = nearest(rows, at).and_then(|row| match (row.new, row.old) {
        (Some(line), _) => Some((DiffSide::Modified, line)),
        (None, old) => Some((DiffSide::Original, old?)),
    });
    if let Some((side, line)) = position {
        state.scroll_to_line(DiffLinePosition::new(path, side, line as usize), cx);
    }
}
