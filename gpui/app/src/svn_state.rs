//! SVN 混合仓库的状态：基线和工作副本对不对得上，有没有停在半路的同步。
//!
//! 完整核对要跑 `svn status`，大工作副本上要几秒。所以先看它的输入变了没有，
//! 没变就沿用上次的结论：存盘、切窗口都很频繁。

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::assets::IconName;
use gpui_kit::*;
use jiff::Timestamp;
use jkk_core::engine::svn_config::{config_path, BASELINE_BRANCH};
use jkk_core::engine::svn_follow_mark::{wc_db_stamps, write_mark, WcDbStamp};
use jkk_core::engine::svn_sync::{check_sync, SyncStatus, SyncVerdict};
use jkk_core::engine::{git_read, svn_init, svn_journal, svn_lock};
use jkk_view::svn::{banner, Banner, Facts, Sync, Tone};

use crate::icons::icon;
use crate::{theme, JkkWindow};

/// 过这么久再看一眼。SVN 最后一次写 wc.db 没有文件事件，正式版也是这个间隔。
const RECHECK: Duration = Duration::from_secs(2);

/// 展开后最多列这么多文件，再多画起来会卡。
const LISTED: usize = 200;

/// 核对结果由这些决定。
#[derive(Debug, Clone, PartialEq)]
struct Inputs {
    wc_dbs: Vec<WcDbStamp>,
    branch: Option<String>,
    /// 当前分支从基线的哪里分出来。不用 HEAD：普通提交不影响结论，不该重跑
    fork: Option<String>,
    base: Option<String>,
    config: Option<Vec<u8>>,
}

fn inputs(repo: &str) -> Option<Inputs> {
    let base = format!("refs/heads/{BASELINE_BRANCH}");
    Some(Inputs {
        // 读不出来就没有依据说没变
        wc_dbs: wc_db_stamps(repo).ok()?,
        branch: git_read::symbolic_head(repo).ok()?,
        fork: git_read::merge_base(repo, "HEAD", &base).ok().flatten(),
        base: git_read::resolve(repo, &base).ok()?,
        config: std::fs::read(config_path(repo)).ok(),
    })
}

type Stat = Option<(SystemTime, u64)>;

/// 别的 SVN 客户端占着工作副本时，看它还在不在写。
#[derive(Debug, Clone)]
struct Writing {
    dbs: Vec<Stat>,
    /// 从什么时候起没再变过
    since: Instant,
}

/// 一次成功的核对。
#[derive(Debug, Clone)]
pub struct Known {
    inputs: Option<Inputs>,
    pub status: SyncStatus,
    writing: Option<Writing>,
}

impl Known {
    pub fn locked(&self) -> bool {
        matches!(self.status.verdict, SyncVerdict::WcLocked { .. })
    }

    /// 工作副本被占着，而且还在写：先别核对，只看文件时间，不跑 svn 命令。
    /// 长时间的更新途中反复扫 wc.db，又慢，还可能让那次更新等锁超时而中断。
    fn still_writing(&self, now: Instant) -> Option<Known> {
        let (SyncVerdict::WcLocked { .. }, Some(inputs)) = (&self.status.verdict, &self.inputs)
        else {
            return None;
        };
        let stat = |root: &str| -> Stat {
            let meta = std::fs::metadata(Path::new(root).join(".svn/wc.db")).ok()?;
            Some((meta.modified().ok()?, meta.len()))
        };
        let dbs: Vec<Stat> = inputs.wc_dbs.iter().map(|w| stat(&w.wc_root)).collect();
        let since = match &self.writing {
            Some(w) if w.dbs == dbs => w.since,
            _ => now,
        };
        // 文件变化一个接一个地来，要隔够时间才算停了
        (now.duration_since(since) < RECHECK).then(|| Known {
            writing: Some(Writing { dbs, since }),
            ..self.clone()
        })
    }
}

pub struct Checked {
    pub facts: Facts,
    pub known: Option<Arc<Known>>,
    /// 这次真的重新核对过
    fresh: bool,
}

/// 读一遍状态。`known`：上次的结论，输入没变就沿用。只在混合仓库上、后台线程里调用。
pub fn check(repo: &str, known: Option<Arc<Known>>) -> Checked {
    let mut sync = read_sync(repo);
    let mut out = Checked {
        facts: Facts {
            old_eol: svn_init::eol_status(repo).is_ok_and(|e| e.needs_migration),
            ..Facts::default()
        },
        known,
        fresh: false,
    };
    // 同步途中的样子不能算数，等它结束再核对
    let waiting = out
        .known
        .as_ref()
        .and_then(|k| k.still_writing(Instant::now()));
    if let Some(waiting) = waiting {
        out.known = Some(Arc::new(waiting));
    } else if !matches!(sync, Sync::Running(_)) {
        // 先读输入再核对：核对途中又变了的，下次会发现对不上
        let now = inputs(repo);
        let same = now.is_some() && out.known.as_ref().is_some_and(|k| k.inputs == now);
        if !same {
            // 登记着读：同一个程序里这时开始的同步会等它读完
            let result = svn_lock::background_read(repo).and_then(|_read| check_sync(repo));
            // 别的程序不会等。核对途中开始过同步的，结果是半成品，不要
            let after = read_sync(repo);
            let disturbed = after != sync;
            sync = after;
            match result {
                // 算作有变化：过一会儿要重新核对
                _ if disturbed => out.fresh = true,
                Ok(status) => {
                    out.known = Some(Arc::new(Known {
                        inputs: now,
                        status,
                        writing: None,
                    }));
                    out.fresh = true;
                }
                Err(e) if e.code == "svn_no_baseline" => {
                    out.known = None;
                    out.facts.baseline_missing = true;
                }
                Err(e) => out.facts.problem = Some(e.message),
            }
        }
    }
    out.facts.sync = sync;
    out.facts.status = out.known.as_ref().map(|k| k.status.clone());
    out
}

fn read_sync(repo: &str) -> Sync {
    if svn_lock::is_held(repo) {
        return Sync::Running(svn_lock::holder(repo));
    }
    match svn_journal::read(repo) {
        Ok(None) => Sync::Idle,
        // 刚好在两次读之间开始的同步，不是上次没收尾的
        Ok(Some(_)) if svn_lock::is_held(repo) => Sync::Running(svn_lock::holder(repo)),
        Ok(Some(journal)) => Sync::Unfinished(Box::new(journal)),
        Err(e) => Sync::Unreadable(e.message),
    }
}

/// 离开窗口时记一份快照，跟进靠它分清谁先谁后。
/// 只在工作副本还是核对过的样子时记：晚于外部提交的快照会让跟进判断错。
fn mark(repo: &str, known: &Known) {
    // 同步途中 HEAD 停在基线上、改动压在 stash 里，记下的不是用户的样子。
    // 登记着读，从这里到写完之间开始的同步会等
    let Ok(_read) = svn_lock::background_read(repo) else {
        return;
    };
    let unchanged = match (&known.inputs, wc_db_stamps(repo)) {
        (Some(inputs), Ok(now)) => inputs.wc_dbs == now,
        _ => false,
    };
    if unchanged && known.status.verdict == SyncVerdict::InSync && read_sync(repo) == Sync::Idle {
        // 没记成时跟进会用更早的那份，更保守，不用打扰用户
        let _ = write_mark(repo);
    }
}

#[derive(Default)]
pub struct SvnState {
    hybrid: bool,
    facts: Facts,
    known: Option<Arc<Known>>,
    /// 正在核对。丢掉它结果就不会送到，换仓库时靠这个作废
    checking: Option<Task<()>>,
    /// 核对途中又有变化
    again: bool,
    /// 过一会儿再看一眼
    later: Option<Task<()>>,
    /// 横幅展开着
    open: bool,
}

impl JkkWindow {
    /// 读完一次图，也就是仓库有过变化。
    pub fn svn_changed(&mut self, hybrid: bool, cx: &mut Context<Self>) {
        if hybrid {
            self.svn_state.hybrid = true;
            self.check_svn(false, cx);
        } else if self.svn_state.hybrid {
            self.svn_state = SvnState::default();
            self.local.update(cx, |local, _| local.set_svn(None));
        }
    }

    /// `trailing`：没有新的变化，只是过一会儿再看一眼。
    pub fn check_svn(&mut self, trailing: bool, cx: &mut Context<Self>) {
        // 看不见的标签页不核对，切过来时会补
        if !self.svn_state.hybrid || !self.shown {
            return;
        }
        if self.svn_state.checking.is_some() {
            self.svn_state.again |= !trailing;
            return;
        }
        let Some(repo) = self.repo_path() else { return };
        let known = self.svn_state.known.clone();
        let work = cx
            .background_executor()
            .spawn(async move { check(&repo, known) });
        self.svn_state.later = None;
        self.svn_state.checking = Some(cx.spawn(async move |this, cx| {
            let checked = work.await;
            let _ = this.update(cx, |this, cx| this.took_svn(checked, trailing, cx));
        }));
    }

    fn took_svn(&mut self, checked: Checked, trailing: bool, cx: &mut Context<Self>) {
        let state = &mut self.svn_state;
        state.checking = None;
        // 有人占着时一直看到它结束；否则看到没有新变化为止
        let busy = matches!(checked.facts.sync, Sync::Running(_))
            || matches!(&checked.facts.status, Some(s) if matches!(s.verdict, SyncVerdict::WcLocked { .. }));
        let later = busy || checked.fresh || !trailing;
        state.facts = checked.facts;
        state.known.clone_from(&checked.known);
        self.local
            .update(cx, |local, _| local.set_svn(checked.known));
        if std::mem::take(&mut self.svn_state.again) {
            self.check_svn(false, cx);
        } else if later {
            self.svn_state.later = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RECHECK).await;
                let _ = this.update(cx, |this, cx| this.check_svn(true, cx));
            }));
        }
        cx.notify();
    }

    /// 切回或离开了这个窗口。
    pub fn on_window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if active {
            self.check_svn(false, cx);
        } else if self.shown {
            self.mark_svn(cx);
        }
    }

    /// 离开这个仓库：窗口失去焦点，或切到了别的标签页。
    pub fn mark_svn(&mut self, cx: &mut Context<Self>) {
        let state = &self.svn_state;
        // 正在核对时结论可能马上就变
        let settled = state.checking.is_none()
            && state.facts.problem.is_none()
            && state.facts.sync == Sync::Idle;
        if let (true, Some(known), Some(repo)) = (settled, state.known.clone(), self.repo_path()) {
            cx.background_executor()
                .spawn(async move { mark(&repo, &known) })
                .detach();
        }
    }

    pub fn svn_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let now = u64::try_from(Timestamp::now().as_second()).unwrap_or_default();
        let b = banner(&self.svn_state.facts, now)?;
        let open = self.svn_state.open;
        let (bg, color, mark) = match b.tone {
            Tone::Quiet => (theme::RAISED, theme::MID, IconName::Info),
            Tone::Warn => (theme::WARN_BG, theme::WARN, IconName::TriangleAlert),
            Tone::Danger => (theme::WARN_BG, theme::ERROR, IconName::TriangleAlert),
        };
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex_none()
                .px(px(10.))
                .py(px(3.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(theme::BORDER))
                .bg(rgb(theme::RAISED))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
                .child(label)
                .test_support()
        };
        let copy = b.command.clone().map(|command| {
            button("svn-copy", "复制命令").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
            })
        });
        let more = button("svn-more", if open { "收起" } else { "详情" }).on_click(cx.listener(
            |this, _, _, cx| {
                this.svn_state.open = !this.svn_state.open;
                cx.notify();
            },
        ));
        let line = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon(mark, 15.).text_color(rgb(color)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(10.))
                    .child(div().font_weight(FontWeight::MEDIUM).child(b.title.clone()))
                    .child(div().text_color(rgb(theme::MID)).child(b.todo.clone())),
            )
            .children(copy)
            .child(more);
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px_3()
                .py(px(5.))
                .bg(rgb(bg))
                .text_color(rgb(theme::FG))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .child(line)
                .children(open.then(|| details(b))),
        )
    }

    #[cfg(test)]
    pub fn svn_banner(&self) -> Option<Banner> {
        banner(&self.svn_state.facts, 0)
    }
}

fn details(b: Banner) -> impl IntoElement {
    let left = b.files.len().saturating_sub(LISTED);
    div()
        .id("svn-detail")
        .max_h(px(200.))
        .overflow_y_scroll()
        // 和标题对齐
        .pl(px(23.))
        .pb(px(4.))
        .text_color(rgb(theme::MID))
        .child(b.detail)
        .children(b.command.map(|c| {
            div()
                .mt(px(4.))
                .font_family(theme::MONO_FONT)
                .text_color(rgb(theme::FG))
                .child(c)
        }))
        .children(b.files.into_iter().take(LISTED).map(|f| {
            div()
                .font_family(theme::MONO_FONT)
                .text_color(rgb(theme::FG))
                .child(f)
        }))
        .children((left > 0).then(|| format!("…还有 {left} 个")))
}

#[cfg(test)]
#[path = "svn_state_tests.rs"]
mod tests;
