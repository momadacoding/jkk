//! SVN 混合仓库的状态：基线和工作副本对不对得上，有没有停在半路的同步。
//!
//! 完整核对要跑 `svn status`，大工作副本上要几秒。所以先看它的输入变了没有，
//! 没变就沿用上次的结论：存盘、切窗口都很频繁。

use std::io::ErrorKind;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::assets::IconName;
use gpui_kit::*;
use jiff::Timestamp;
use jkk_core::engine::svn_config::{config_path, BASELINE_BRANCH};
use jkk_core::engine::svn_conflict::{list_conflicts, SvnConflict};
use jkk_core::engine::svn_follow_mark::{wc_db_stamps, write_mark, WcDbStamp};
use jkk_core::engine::svn_journal::Journal;
use jkk_core::engine::svn_restore_local_only::{pending_restores, PendingRestore};
use jkk_core::engine::svn_sync::{check_sync, SyncStatus, SyncVerdict};
use jkk_core::engine::svn_sync_in::{stranded_edits, wip_where, RecoveryRead};
use jkk_core::engine::{git_read, proc, svn_init, svn_journal, svn_lock};
use jkk_view::graph::standing::OnDisk;
use jkk_view::svn::auto::Auto;
use jkk_view::svn::hooks::Hooked;
use jkk_view::svn::local_only::missing;
use jkk_view::svn::sheet::Said;
use jkk_view::svn::{banner, Action, Banner, Facts, Stranded, Sync, Tone};

use crate::baseline_check::Check;
use crate::group_dialog::GroupDialog;
use crate::icons::icon;
use crate::ops::Op;
use crate::server_audit::Audit;
use crate::svn_flow::hold_baseline;
use crate::svn_flow::{Popup, SvnOp};
use crate::{theme, JkkWindow};
use jkk_core::engine::svn_extend::{interrupted, settle_interrupted};

/// 过这么久再看一眼。SVN 最后一次写 wc.db 没有文件事件，正式版也是这个间隔。
const RECHECK: Duration = Duration::from_secs(2);

/// 展开后最多列这么多文件，再多画起来会卡。
const LISTED: usize = 200;

/// 核对结果由这些决定。
#[derive(Debug, Clone, PartialEq)]
pub struct Inputs {
    wc_dbs: Vec<WcDbStamp>,
    branch: Option<String>,
    /// 当前分支从基线的哪里分出来。不用 HEAD：普通提交不影响结论，不该重跑
    fork: Option<String>,
    pub base: Option<String>,
    config: Option<Vec<u8>>,
}

pub fn inputs(repo: &str) -> Option<Inputs> {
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

/// 读「更新到哪」最多花这么久。
const DISK_LIMIT: Duration = Duration::from_secs(10);

/// 同一个样子的工作副本读不成这么多次，就不再读。刚开机磁盘慢，第二次往往就成了。
const DISK_TRIES: u8 = 3;

#[derive(Debug, PartialEq)]
enum DiskRead {
    Done(OnDisk),
    /// 太慢，或者 `svnversion` 跑不起来
    Failed,
    /// 有同步开始了，或者途中又变了。不算读不成
    Later,
}

/// 工作副本是 `of` 这个样子时，更新到了哪。
#[derive(Debug)]
struct DiskState {
    of: Vec<WcDbStamp>,
    disk: Option<OnDisk>,
    failed: u8,
}

impl DiskState {
    fn settled(&self) -> bool {
        self.disk.is_some() || self.failed >= DISK_TRIES
    }

    /// 记下又读了一次的结果。
    fn after(before: Option<Self>, of: Vec<WcDbStamp>, read: DiskRead) -> Option<Self> {
        let failed = before.as_ref().filter(|b| b.of == of);
        let failed = failed.map_or(0, |b| b.failed);
        let (disk, failed) = match read {
            DiskRead::Done(disk) => (Some(disk), 0),
            DiskRead::Failed => (None, failed + 1),
            DiskRead::Later => return before,
        };
        Some(DiskState { of, disk, failed })
    }
}

/// 各个工作副本合起来更新到哪。只问 `svnversion`：逐个列节点在 2 万文件上要慢 6 倍。
fn on_disk(repo: &str, wcs: &[WcDbStamp]) -> DiskRead {
    let Ok(_read) = svn_lock::background_read(repo) else {
        return DiskRead::Later;
    };
    let until = Instant::now() + DISK_LIMIT;
    let mut all: Option<OnDisk> = None;
    for wc in wcs {
        let text = match svnversion(repo, &wc.wc_root, until) {
            Ok(text) => text,
            // 有同步在等：让给它
            Err(e) if e.kind() == ErrorKind::Interrupted => return DiskRead::Later,
            Err(_) => return DiskRead::Failed,
        };
        let Some(one) = OnDisk::parse(&text) else {
            return DiskRead::Failed;
        };
        all = Some(all.map_or(one, |all| all.and(one)));
    }
    // 读的途中又变了，读到的是半成品
    let same = wc_db_stamps(repo).is_ok_and(|now| now == wcs);
    match all {
        _ if !same => DiskRead::Later,
        Some(all) => DiskRead::Done(all),
        None => DiskRead::Failed,
    }
}

/// 到点了、有同步要开始，就停下来：同步拿到锁之后会等这次读完。
fn svnversion(repo: &str, root: &str, until: Instant) -> std::io::Result<String> {
    let mut child = proc::hidden_command("svnversion")
        .args(["-n", "."])
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    proc::end_with_app(&child);
    // 输出只有一行，不会塞满管道
    while child.try_wait()?.is_none() {
        let stop = if svn_lock::is_held(repo) {
            ErrorKind::Interrupted
        } else if Instant::now() >= until {
            ErrorKind::TimedOut
        } else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        child.kill()?;
        child.wait()?;
        return Err(stop.into());
    }
    let out = child.wait_with_output()?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// 图上标哪些 revision 当前分支还没有，靠这些。
pub struct Seen {
    known: Arc<Known>,
    /// 读不出来、还没读到时为 None，图上就不标「未更新」
    pub disk: Option<OnDisk>,
}

impl Seen {
    pub fn status(&self) -> &SyncStatus {
        &self.known.status
    }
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
    head: Option<String>,
    /// 磁盘上缺「仅本地」补丁的文件。这次说不准时为 None
    missing: Option<Vec<PendingRestore>>,
    /// 这次真的重新核对过
    fresh: bool,
}

/// 读一遍状态。`known`：上次的结论，输入没变就沿用。只在混合仓库上、后台线程里调用。
pub fn check(repo: &str, known: Option<Arc<Known>>) -> Checked {
    settle_extensions(repo);
    let mut sync = read_sync(repo);
    let mut out = Checked {
        facts: Facts {
            old_eol: svn_init::eol_status(repo).is_ok_and(|e| e.needs_migration),
            ..Facts::default()
        },
        known,
        head: git_read::resolve(repo, "HEAD").ok().flatten(),
        missing: None,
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
    if let Sync::Unfinished(journal) = &sync {
        out.facts.stranded = stranded(repo, journal);
    }
    // 同步途中引擎一律答「没有」，那不是真的没有
    if !matches!(sync, Sync::Running(_)) {
        out.missing = pending_restores(repo).ok();
    }
    out.facts.sync = sync;
    out.facts.status = out.known.as_ref().map(|k| k.status.clone());
    out
}

/// 上一次纳入扩展名中途被强行结束：配置换了、基线没换，顺手收拾。
/// 要在登记读之前：拿锁会等登记着的读。拿不到锁就留到下一次；
/// 收拾不了的，打开「纳入更多扩展名」时说原因。
fn settle_extensions(repo: &str) {
    if !interrupted(repo) {
        return;
    }
    let settled = hold_baseline(repo).and_then(|_lock| settle_interrupted(repo));
    if let Err(e) = settled {
        log::warn!("没能收拾上一次纳入扩展名：[{}] {}", e.code, e.message);
    }
}

/// 更新停在半路、工作区是服务器原版时，改动都在哪、被什么卡住。
fn stranded(repo: &str, journal: &Journal) -> Option<Stranded> {
    let wip = wip_where(repo, journal);
    if journal.flow != svn_journal::Flow::SyncIn || !wip.on_baseline {
        return None;
    }
    // 登记着读：点「继续」时引擎会等它读完，不当成别的 SVN 程序在用
    let _reading = RecoveryRead::start();
    Some(Stranded {
        wip,
        conflicts: list_conflicts(repo).ok(),
        edited: stranded_edits(repo).unwrap_or_default(),
    })
}

pub fn read_sync(repo: &str) -> Sync {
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
    pub facts: Facts,
    /// 核对那一刻的 HEAD
    pub head: Option<String>,
    pub auto: Auto,
    pub auto_retry: Option<Task<()>>,
    /// 做完的结果，一条一行
    pub said: Vec<Said>,
    /// 停在半路的那一次的详情：文件清单、备份编号。横幅上没有这些
    pub stopped: Option<Said>,
    /// 等着弹出来的
    pub popup: Option<Popup>,
    /// 开着的按组提交框。关掉之后就没了
    pub group: Option<WeakEntity<GroupDialog>>,
    /// 提交有了结局，该关掉它了
    pub group_over: bool,
    /// 磁盘上缺「仅本地」补丁、现在就能放回的文件
    pub missing: Vec<PendingRestore>,
    /// 更新留下的 SVN 冲突
    pub conflicts: Vec<SvnConflict>,
    /// 正在跑、或者还没看过结果的体检
    pub check: Option<Check>,
    /// 在哪条基线上、哪组文件体检过没问题，不再为它们提醒
    pub cleared: Option<(Option<String>, Vec<String>)>,
    /// 等改动停下来，去查 git 和 SVN 说法不一的文件
    pub comparing: Option<Task<()>>,
    /// 正在查
    pub finding: bool,
    /// 查的时候又有变化
    pub find_again: bool,
    /// TortoiseSVN 钩子挂着没有。还没读到时为 None
    pub hooks: Option<Hooked>,
    pub audit: Audit,
    known: Option<Arc<Known>>,
    disk: Option<DiskState>,
    reading_disk: Option<Task<()>>,
    /// 正在核对。丢掉它结果就不会送到，换仓库时靠这个作废
    checking: Option<Task<()>>,
    /// 核对途中又有变化
    again: bool,
    /// 过一会儿再看一眼
    later: Option<Task<()>>,
    /// 用户展开或收起过横幅
    open: Option<bool>,
}

impl SvnState {
    /// 最近一次没核对成，旧结论就不算数
    pub fn seen(&self) -> Option<Seen> {
        let failed = self.facts.problem.is_some();
        let known = self.known.clone().filter(|_| !failed)?;
        let wcs = known.inputs.as_ref().map(|i| &i.wc_dbs);
        let read = self.disk.as_ref().filter(|d| Some(&d.of) == wcs);
        Some(Seen {
            disk: read.and_then(|d| d.disk),
            known,
        })
    }

    /// 该去读「更新到哪」了：工作副本变过，而且结论用得上它。被占着时不读，免得那次更新等锁超时。
    fn disk_wanted(&self) -> Option<Vec<WcDbStamp>> {
        let known = self.known.as_ref()?;
        let useful = matches!(
            known.status.verdict,
            SyncVerdict::InSync | SyncVerdict::ExternallyAdvanced { .. }
        );
        if !useful || self.facts.sync != Sync::Idle || self.reading_disk.is_some() {
            return None;
        }
        let wcs = &known.inputs.as_ref()?.wc_dbs;
        let settled = matches!(&self.disk, Some(d) if d.of == *wcs && d.settled());
        (!settled).then(|| wcs.clone())
    }

    /// 最近一次核对时的样子。
    pub fn inputs(&self) -> Option<&Inputs> {
        self.known.as_ref()?.inputs.as_ref()
    }

    /// 最近一次核对时的基线。
    pub fn base(&self) -> Option<&String> {
        self.inputs()?.base.as_ref()
    }

    pub fn unfinished(&self) -> bool {
        matches!(self.facts.sync, Sync::Unfinished(_))
    }

    /// 不是混合仓库时为 None。
    pub fn can_update(&self) -> Option<bool> {
        self.hybrid.then(|| self.facts.sync == Sync::Idle)
    }

    /// 自己刚做完一次。`status`：顺带算出来的结论；没有就等下一次核对，不留着旧的。
    pub fn take_result(&mut self, sync: Sync, status: Option<SyncStatus>) {
        self.facts = Facts {
            sync,
            status: status.clone(),
            audit: self.facts.audit.take(),
            ..Facts::default()
        };
        // 不记输入：下一次一定重新核对，这份只用来先把横幅换掉
        self.known = status.map(|status| {
            Arc::new(Known {
                inputs: None,
                status,
                writing: None,
            })
        });
        self.open = None;
    }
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
        let moved = checked.fresh || !trailing;
        let later = busy || moved;
        if state.facts.sync != checked.facts.sync {
            state.open = None;
        }
        let mismatch = state.facts.mismatch.take();
        let audit = state.facts.audit.take();
        state.facts = Facts {
            mismatch,
            audit,
            ..checked.facts
        };
        state.head = checked.head;
        if let Some(missing) = checked.missing {
            state.missing = missing;
        }
        state.known.clone_from(&checked.known);
        state.renew_skip();
        let again = std::mem::take(&mut state.again);
        let recheck_conflicts = !state.conflicts.is_empty() && checked.fresh;
        self.local
            .update(cx, |local, _| local.set_svn(checked.known));
        if recheck_conflicts {
            // 可能在 TortoiseSVN 里解决了
            self.list_svn_conflicts(false, cx);
        }
        let later = (!again && self.auto_follow(cx)) || later;
        self.drop_outdated_check();
        if moved {
            self.look_for_mismatch(cx);
            self.plan_audit(cx);
        }
        self.read_disk(cx);
        if again {
            self.check_svn(false, cx);
        } else if later {
            self.svn_state.later = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RECHECK).await;
                let _ = this.update(cx, |this, cx| this.check_svn(true, cx));
            }));
        }
        cx.notify();
    }

    /// 不放进核对里：它要走遍整个工作副本，横幅和提交都不该等。
    fn read_disk(&mut self, cx: &mut Context<Self>) {
        // 自动跟进可能刚开始，做完会再核对一次
        if self.doing().is_some() {
            return;
        }
        let (Some(repo), Some(wcs)) = (self.repo_path(), self.svn_state.disk_wanted()) else {
            return;
        };
        let work = cx.background_executor().spawn(async move {
            let disk = on_disk(&repo, &wcs);
            (wcs, disk)
        });
        self.svn_state.reading_disk = Some(cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |this, cx| {
                this.svn_state.reading_disk = None;
                let (of, disk) = read;
                let known = this.svn_state.known.as_ref();
                let now = known.and_then(|k| k.inputs.as_ref());
                let moved = now.is_some_and(|i| i.wc_dbs != of);
                let before = this.svn_state.disk.take();
                this.svn_state.disk = DiskState::after(before, of, disk);
                cx.notify();
                if moved {
                    // 途中又核对过一次：按新的样子再读
                    this.read_disk(cx);
                }
            });
        }));
    }

    /// 切回或离开了这个窗口。
    pub fn on_window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if active {
            self.svn_state.auto.look_again();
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
        // 自己正在做：工具栏上已经写着
        let own = self.on_svn_now();
        if own && matches!(self.svn_state.facts.sync, Sync::Running(_)) {
            return None;
        }
        let now = u64::try_from(Timestamp::now().as_second()).unwrap_or_default();
        let b = banner(&self.svn_state.facts, now)?;
        let open = self.svn_state.open.unwrap_or(b.open);
        let busy = own || self.checking || self.local.read(cx).busy();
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
                crate::copied::copy("命令", command.clone(), cx);
            })
        });
        let more = button("svn-more", if open { "收起" } else { "详情" }).on_click(cx.listener(
            move |this, _, _, cx| {
                this.svn_state.open = Some(!open);
                cx.notify();
            },
        ));
        let actions = b.actions.iter().enumerate().map(|(ix, (action, label))| {
            let action = *action;
            let d = div()
                .id(match action {
                    Action::Follow => "svn-follow",
                    Action::Continue => "svn-continue",
                    Action::Abort => "svn-abort",
                    Action::OpenConflicts => "svn-open-conflicts",
                    Action::Check => "svn-check",
                    Action::Rebuild => "svn-rebuild",
                    Action::MigrateEol => "svn-migrate",
                })
                .flex_none()
                .px(px(10.))
                .py(px(3.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(theme::BORDER))
                .child(label.clone())
                .test_support();
            if busy {
                return d.text_color(rgb(theme::META));
            }
            let d = if ix == 0 && action != Action::Abort {
                d.bg(rgb(theme::ACCENT))
                    .text_color(rgb(theme::ON_ACCENT))
                    .hover(|s| s.bg(rgb(theme::ACCENT_HOVER)))
            } else {
                d.bg(rgb(theme::RAISED))
                    .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
            };
            d.cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| this.on_svn(action, window, cx)))
        });
        let actions: Vec<_> = actions.collect();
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
            .children(actions)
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

    /// 做完的结果，和更新留下的 SVN 冲突，一条一行。
    pub fn svn_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let state = &self.svn_state;
        let button = |id: ElementId, label: &'static str| {
            div()
                .id(id)
                .flex_none()
                .px(px(8.))
                .rounded_sm()
                .bg(rgb(theme::RAISED))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme::RAISED_HOVER)))
                .child(label)
                .test_support()
        };
        let row = |warn: bool, title: String, summary: String| {
            let color = if warn { theme::WARN } else { theme::ADDED };
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .px_3()
                .py(px(4.))
                .border_b_1()
                .border_color(rgb(theme::BORDER))
                .child(div().flex_none().text_color(rgb(color)).child(title))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(theme::MID))
                        .child(summary),
                )
        };
        let mut rows = Vec::new();
        if !state.conflicts.is_empty() {
            let title = format!("SVN 有 {} 处冲突没解决", state.conflicts.len());
            rows.push(
                row(true, title, "解决之前不能再从 SVN 更新".to_string()).child(
                    button("svn-conflicts".into(), "处理…").on_click(
                        cx.listener(|this, _, window, cx| this.show_svn_conflicts(window, cx)),
                    ),
                ),
            );
        }
        if let Some((title, warn, running)) = self.check_row() {
            let (summary, open) = if running {
                ("在后台和 SVN 服务器核对，可以接着做别的", "打开")
            } else {
                ("", "查看")
            };
            let line =
                row(warn, title, summary.to_string())
                    .child(button("check-open".into(), open).on_click(
                        cx.listener(|this, _, window, cx| this.reopen_check(window, cx)),
                    ));
            let close =
                button("check-dismiss".into(), "关闭").on_click(cx.listener(|this, _, _, cx| {
                    this.drop_old_check();
                    cx.notify();
                }));
            rows.push(line.children((!running).then_some(close)));
        }
        if let Some(said) = self.audit_row() {
            rows.push(row(true, said.title.clone(), said.summary.clone()).child(
                button("svn-audit".into(), "查看详情").on_click(
                    cx.listener(move |this, _, window, cx| this.show_said(&said, window, cx)),
                ),
            ));
        }
        if let Some((title, why)) = state.hooks.as_ref().and_then(Hooked::warning) {
            rows.push(
                row(true, title, why).child(
                    button("svn-hooks".into(), "处理…")
                        .on_click(cx.listener(|this, _, window, cx| this.ask_hooks(window, cx))),
                ),
            );
        }
        if let Some(said) = missing(&state.missing) {
            let files: Vec<String> = state.missing.iter().map(|p| p.path.clone()).collect();
            let (put, leave) = (files.clone(), files);
            let shown = said.clone();
            let line = row(true, said.title, said.summary).child(
                button("svn-missing".into(), "查看详情").on_click(
                    cx.listener(move |this, _, window, cx| this.show_said(&shown, window, cx)),
                ),
            );
            let line = if self.doing().is_some() {
                line
            } else {
                line.child(button("svn-restore".into(), "放回").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.start(Op::Svn(SvnOp::RestorePatches(put.clone())), cx);
                    },
                )))
                .child(button("svn-leave".into(), "不放回").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.start(Op::Svn(SvnOp::LeavePatches(leave.clone())), cx);
                    },
                )))
            };
            rows.push(line);
        }
        if let Some(said) = state.stopped.as_ref().filter(|_| state.unfinished()) {
            let shown = said.clone();
            rows.push(row(true, said.title.clone(), said.summary.clone()).child(
                button("svn-stopped".into(), "查看详情").on_click(
                    cx.listener(move |this, _, window, cx| this.show_said(&shown, window, cx)),
                ),
            ));
        }
        for (ix, said) in state.said.iter().enumerate() {
            let shown = said.clone();
            let more = said.sheet.is_some().then(|| {
                button(("svn-said", ix).into(), "查看详情").on_click(
                    cx.listener(move |this, _, window, cx| this.show_said(&shown, window, cx)),
                )
            });
            let close = button(("svn-said-close", ix).into(), "关闭").on_click(cx.listener(
                move |this, _, _, cx| {
                    if ix < this.svn_state.said.len() {
                        this.svn_state.said.remove(ix);
                    }
                    cx.notify();
                },
            ));
            rows.push(
                row(said.attention, said.title.clone(), said.summary.clone())
                    .children(more)
                    .child(close),
            );
        }
        rows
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
