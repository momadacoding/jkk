//! 监听一个仓库，值得刷新时叫醒前端。
//!
//! 不依赖 Tauri：变化用回调报告，Tauri 应用（`commands::watch`）和 GPUI 前端共用这一份判断。
//! 要挂哪些目录见 `engine::watch`。

use crate::engine::ignore::is_ignored;
use crate::engine::path::normalize;
use crate::engine::svn_lock;
use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// 同步期间被挂起的仓库（归一化路径）。
///
/// spec §5.2：`svn update` 一次改动成百上千个文件，300ms 去抖压不住；流程跑到
/// 一半发出的 `repo-changed` 会让前端读到「已切到基线分支但还没落新基线」的
/// 中间态，界面上闪出「改动全没了」的假象。
///
/// 用「挂起」而不是「停掉再重建」：停掉会丢掉引用计数（多个标签页共用一条线程），
/// 重建还要重新遍历目录树。
///
/// # 必须计数，不能是集合
///
/// 同一仓库可以开在两个标签页里。A 的更新正在跑时 B 点了「继续」，B 的命令也会
/// 挂起、然后因拿不到锁很快返回——集合的话 B 的恢复会把 A 的挂起一起撤掉
/// （2c 独立 review I2）。计数到 0 才算恢复。
static SUSPENDED: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();

fn suspended() -> &'static Mutex<HashMap<String, usize>> {
    SUSPENDED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 挂起某个仓库的刷新事件。**同步流程开始时调**（spec §5.2）。
///
/// 锁中毒时静默放弃：挂起失败的后果只是同步期间多刷新几次界面，而在这里 panic
/// 会把整个同步流程带走。
pub fn suspend_watch(path: &str) {
    if let Ok(mut s) = suspended().lock() {
        *s.entry(normalize(path)).or_insert(0) += 1;
    }
}

/// 恢复刷新事件。调用方在恢复之后**必须主动发一次 `repo-changed`**（§5.2），
/// 否则挂起期间攒下的那一大批改动没有任何事件去告诉前端。
pub fn resume_watch(path: &str) {
    if let Ok(mut s) = suspended().lock() {
        let key = normalize(path);
        // 没挂起过的恢复是无害的空操作：失败路径可能在挂起之前就走到这里
        if let Some(n) = s.get_mut(&key) {
            *n -= 1;
            if *n == 0 {
                s.remove(&key);
            }
        }
    }
}

pub fn is_watch_suspended(path: &str) -> bool {
    suspended()
        .lock()
        .map(|s| s.contains_key(&normalize(path)))
        .unwrap_or(false)
}

/// 挂起监听的 RAII 守卫（spec §5.2，2b 独立 review N3）。
///
/// 构造即挂起，Drop 即恢复。**不要**在同步流程里手写成对的
/// `suspend_watch` / `resume_watch`：中间任何一个 `?` 早退或 panic 都会让
/// watcher 永远停着——之后外部的每一次改动界面都看不见，而且没有任何报错。
///
/// 恢复之后「主动发一次 `repo-changed`」不在这里做：怎么通知前端是各前端自己的事。
/// Tauri 版由命令层在守卫 drop 之后补发，见 `commands/svn_sync.rs`。
pub struct WatchSuspension {
    path: String,
}

impl WatchSuspension {
    pub fn new(path: &str) -> Self {
        suspend_watch(path);
        Self {
            path: path.to_string(),
        }
    }
}

impl Drop for WatchSuspension {
    fn drop(&mut self) {
        resume_watch(&self.path);
    }
}

/// 本应用自己写 index（Stage / Unstage）的登记：归一化路径 → 在写的次数、这一轮写开始的时刻、
/// 最后一次写完时 index 的指纹。
///
/// 2026-11-05 排查报告 6.13 方案 B：Stage 之后前端自己会就地刷新「本地改动」；监听再看到
/// `.git/index` 被改，300ms 后又发一次 `repo-changed`，前端随之跑一整轮（状态全量扫描、提交图、
/// stash、merge driver、svn info……），和前端自己那轮抢磁盘和 CPU。这一轮什么新信息都没有：
/// Stage / Unstage 只改 index（`stage_and_unstage_only_touch_the_index` 实测）。
///
/// # 为什么核对指纹而不是开一个时间窗口
///
/// 第一版是「写的过程中加之后 1 秒内的 index 事件都算自己的」。窗口内外部进程也写了 index
/// （终端里 `git add`、mergetool 标记已解决）会被一起吞掉。现在写完记下 index 的指纹，去抖到点要发
/// 事件时再看一次：还是那份就是自己写的；不是就说明之后又有人写过，照常刷新。
///
/// 还要核对时刻：攒着的事件若早于这一轮写开始，就是写之前别人留下的，它的改动已经包含在我们记下的
/// 指纹里，比指纹认不出来（第二轮独立 review 第 4 条）。剩下的缝只有「这一轮写开始」到「git 拿到
/// `index.lock`」之间（起一个 git 进程的工夫）里恰好有外部写入。
static OWN_INDEX_WRITES: OnceLock<Mutex<HashMap<String, OwnWrites>>> = OnceLock::new();

struct OwnWrites {
    running: usize,
    /// 这一轮写开始的时刻：在写次数从 0 变 1 时记下，重叠的几次算同一轮
    started: Option<Instant>,
    /// 最后一次写完时 index 的指纹。读不到（index 不存在、仓库打不开）时为 None：不豁免任何东西
    stamp: Option<IndexStamp>,
}

/// index 的指纹：大小、修改时间、文件末尾的校验和。
///
/// git 写 index 是先写 `index.lock` 再改名，修改时间每次都变——但 FAT/exFAT（2 秒）、部分网络共享的
/// 时间戳很粗，同一个刻度里两次只改了已有条目的写，大小和修改时间都可能一样（第二轮独立 review 第 5 条）。
/// index 末尾是整份内容的校验和（SHA-1 20 字节、SHA-256 32 字节），内容一变它就变，所以再读末尾 32 字节。
#[derive(Clone, PartialEq, Eq, Debug)]
struct IndexStamp {
    len: u64,
    modified: std::time::SystemTime,
    tail: Vec<u8>,
}

fn index_stamp(index: &Path) -> Option<IndexStamp> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(index).ok()?;
    let meta = file.metadata().ok()?;
    let len = meta.len();
    file.seek(SeekFrom::Start(len.saturating_sub(32))).ok()?;
    let mut tail = Vec::with_capacity(32);
    file.read_to_end(&mut tail).ok()?;
    Some(IndexStamp {
        len,
        modified: meta.modified().ok()?,
        tail,
    })
}

fn own_index_writes() -> &'static Mutex<HashMap<String, OwnWrites>> {
    OWN_INDEX_WRITES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 本应用自己写 index 的 RAII 登记：构造即开始，Drop 即结束并记下 index 的指纹。
///
/// 用守卫而不是成对调用，理由同 `WatchSuspension`：中间任何一个 `?` 早退都会让登记永远停在
/// 「在写」，之后这个仓库的 index 事件一直等下去。锁中毒时静默放弃：后果只是多刷新一轮。
/// 命令失败也照样记：git 可能写了一部分，前端在失败时自己全量刷新（`RepoTab` 的 `writeIndex`）。
pub struct OwnIndexWrite {
    key: String,
    path: String,
}

impl OwnIndexWrite {
    pub fn begin(path: &str) -> Self {
        let key = normalize(path);
        if let Ok(mut m) = own_index_writes().lock() {
            let w = m.entry(key.clone()).or_insert(OwnWrites {
                running: 0,
                started: None,
                stamp: None,
            });
            if w.running == 0 {
                w.started = Some(Instant::now());
            }
            w.running += 1;
        }
        Self {
            key,
            path: path.to_string(),
        }
    }
}

impl Drop for OwnIndexWrite {
    fn drop(&mut self) {
        // 先取指纹再减计数：反过来的话，watcher 可能在「不在写了、指纹还是上一次的」那一刻来核对
        let stamp = git2::Repository::open(&self.path)
            .ok()
            .and_then(|r| index_stamp(&r.path().join("index")));
        if let Ok(mut m) = own_index_writes().lock() {
            if let Some(w) = m.get_mut(&self.key) {
                w.running = w.running.saturating_sub(1);
                w.stamp = stamp;
            }
        }
    }
}

/// 只看到「自己写 index 会碰到的路径」时，到点核对的结论。
#[derive(Debug, PartialEq, Eq)]
enum OwnVerdict {
    /// index 还是我们最后写完的那份，事件也都在这一轮写开始之后：不发事件
    Own,
    /// 没登记过、读不到指纹、指纹变了（之后有人又写过）、或者事件早于这一轮写：照常发
    NotOwn,
    /// 本应用的写还没结束：先不判，下一个 tick 再看
    Pending,
}

/// `key` 是 `normalize` 过的路径（watcher 线程里已经算好）；`index` 是这个仓库 gitdir 下的 index；
/// `since` 是攒着的这批事件里最早那条到达的时刻。
fn own_write_verdict(key: &str, index: &Path, since: Instant) -> OwnVerdict {
    let recorded = {
        let Ok(m) = own_index_writes().lock() else {
            return OwnVerdict::NotOwn;
        };
        match m.get(key) {
            None => return OwnVerdict::NotOwn,
            Some(w) if w.running > 0 => return OwnVerdict::Pending,
            Some(w) if w.started.is_none_or(|s| since < s) => return OwnVerdict::NotOwn,
            Some(w) => w.stamp.clone(),
        }
    };
    // 读文件放在锁外：Stage 命令的 Drop 也要拿这把锁
    match recorded {
        Some(stamp) if index_stamp(index).as_ref() == Some(&stamp) => OwnVerdict::Own,
        _ => OwnVerdict::NotOwn,
    }
}

/// Stage / Unstage 在 watcher 眼里会碰到的路径（已规范化）：gitdir 下的 `index`，以及两个只是
/// 「目录项变了」的目录事件——gitdir 本身（`index.lock` 建了又改名）和 commondir 下的 `objects`
/// （新对象落进新的两位前缀子目录）。后两个是 `stage_and_unstage_only_touch_the_index` 实测出来的；
/// 它们本身不带信息，外部真有改动时总有自己那条子路径的事件（index、refs……）。linked worktree 的
/// index 在 per-worktree gitdir 里，对象库在 commondir 里，所以两个目录分开取。
///
/// 路径里带 `/.git/` 的常见布局下，这两个目录事件已经被 `is_relevant` 当成目录丢掉，到不了这里
/// （2026-11-22 T1）；留着是给路径里没有 `.git` 的 gitdir（`--separate-git-dir`）。
struct OwnWritePaths {
    index: PathBuf,
    gitdir: PathBuf,
    objects: PathBuf,
    /// 上一次为 `is_tracked` 重读 index 时，它的大小和修改时间
    read_at: Cell<Option<(u64, SystemTime)>>,
}

impl OwnWritePaths {
    fn of(repo: &git2::Repository) -> Self {
        let gitdir = crate::engine::watch::canonical(repo.path());
        Self {
            index: gitdir.join("index"),
            objects: crate::engine::watch::canonical(repo.commondir()).join("objects"),
            gitdir,
            read_at: Cell::new(None),
        }
    }

    /// 让 `index` 跟上磁盘，文件没变就不碰它。
    ///
    /// 不能每次都 `read(false)`：它判断变没变时也要打开文件看末尾的校验和，而 libgit2 打开时不允许别人
    /// 删除，往忽略目录里连续写日志时 git 可能因此换不掉 index。查大小和时间不挡别人。
    /// 先记时间再读：两步之间又变了的，下次对不上会再读一遍。
    fn refresh(&self, index: &mut git2::Index) -> Result<(), git2::Error> {
        let now = std::fs::metadata(&self.index)
            .and_then(|m| Ok((m.len(), m.modified()?)))
            .ok();
        if now.is_some() && now == self.read_at.get() {
            return Ok(());
        }
        index.read(false)?;
        self.read_at.set(now);
        Ok(())
    }

    /// 事件路径规范化之后是不是这三条之一。
    ///
    /// 事件路径是按监听目标的原始写法给的，而这三条来自 libgit2，两边写法（8.3 短名、大小写、分隔符）
    /// 不同就会失配，见 `engine::watch::watch_targets`。只规范化父目录：`index` 改名的瞬间文件本身
    /// 可能还不在。
    fn contains(&self, target: &Path) -> bool {
        let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
            return false;
        };
        let all = [&self.index, &self.gitdir, &self.objects];
        // 先比文件名，绝大多数事件到这里就结束，不付 `canonicalize` 的代价。Windows 上不区分大小写
        let same_name = |p: &&PathBuf| {
            p.file_name().is_some_and(|n| {
                if cfg!(windows) {
                    n.eq_ignore_ascii_case(name)
                } else {
                    n == name
                }
            })
        };
        if !all.iter().any(same_name) {
            return false;
        }
        let normalized = crate::engine::watch::canonical(parent).join(name);
        all.iter().any(|p| **p == normalized)
    }
}

/// 一条事件路径对刷新意味着什么。
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Wake {
    /// 不相关（被忽略的文件、对象库里的文件、锁文件……）
    No,
    /// 自己写 index 也会碰到的路径：到点核对再决定（`own_write_verdict`）
    IfNotOwn,
    /// 一定要刷新
    Yes,
}

fn classify(
    repo: Option<&git2::Repository>,
    root: &Path,
    own_paths: Option<&OwnWritePaths>,
    target: &Path,
) -> Wake {
    if !is_relevant_with(repo, own_paths, root, target) {
        Wake::No
    } else if own_paths.is_some_and(|o| o.contains(target)) {
        Wake::IfNotOwn
    } else {
        Wake::Yes
    }
}

/// 变更静默这么久之后才发一次 `repo-changed`（尾沿去抖）。
const DEBOUNCE: Duration = Duration::from_millis(300);
/// 轮询 channel 的间隔，需要明显小于 DEBOUNCE 才能及时判定静默。
const TICK: Duration = Duration::from_millis(100);

/// TortoiseSVN 钩子收件箱（`tsvn_inbox::inbox_dir`）在 `.git` 下的位置，正斜杠形式。
const INBOX_EVENTS: &str = "/.git/mygitclient/tsvn-inbox/";

/// 一次 `repo-changed` 是被哪条路径叫醒的（性能记录模式）。
///
/// 2026-11-21 使用报告 §2.1：停在 rebase 冲突上时一秒一轮全量刷新，日志里只有刷新本身，
/// 看不出是哪个文件在变；fixture 里又复现不出来。记下这一批里第一条起作用的路径（`Wake::Yes`，
/// 或核对后不是自己写的 index 一类），下次现场就能直接看到源头。
///
/// `during_suspend`：这一批里有事件是监听挂起期间收到的（2026-11-30 决策日志 T3）。挂起只挡**发**，
/// 不挡攒：恢复前 300ms 内的最后一条会让恢复后多发一次，调用方自己那次之外又是一轮全量刷新。
/// 按**收到**的时刻判，不是按文件改动的时刻：挂起期间改的、恢复后才送到的记成 `false`，所以只是下限
/// （独立 review nit）。
fn cause_record(path: &Path, during_suspend: bool) -> crate::engine::perf::Record {
    let mut rec = crate::engine::perf::Record::rust("watch", "repo-changed cause");
    rec.meta.insert(
        "path".to_string(),
        path.to_string_lossy().into_owned().into(),
    );
    rec.meta
        .insert("duringSuspend".to_string(), during_suspend.into());
    rec
}

/// 仓库生效的 `core.fsmonitor`（含全局、系统配置）归成几类（2026-11-30 决策日志 T3）。
///
/// 值可能是 hook 的路径，不能原样进日志。布尔交给 libgit2 解析，与 git 的规则一致：整数非 0 算真、
/// 只写键名不写值算真、空值算假（独立 review nit）。解析不成布尔的就是 hook 路径。
fn repo_fsmonitor(repo: &git2::Repository) -> &'static str {
    let Ok(cfg) = repo.config() else {
        return "unknown";
    };
    match cfg.get_bool("core.fsmonitor") {
        Ok(true) => "daemon",
        Ok(false) => "off",
        Err(e) if e.code() == git2::ErrorCode::NotFound => "unset",
        Err(_) => "hook",
    }
}

/// 监听开始时记一条：这个仓库会不会有 fsmonitor 的 cookie 事件（T1 修掉的那类刷新回路的前提）。
fn watch_start_record(fsmonitor: &'static str) -> crate::engine::perf::Record {
    let mut rec = crate::engine::perf::Record::rust("watch", "watch start");
    rec.meta.insert("fsmonitor".to_string(), fsmonitor.into());
    rec
}

/// `s`（正斜杠形式）是不是 fsmonitor daemon 自己的文件：`.git/fsmonitor--daemon*`，或 linked worktree 的
/// `.git/worktrees/<名字>/fsmonitor--daemon*`。只认 gitdir 那一层，`refs/heads/fix/fsmonitor--daemon`
/// 这样的 ref 不算（2026-11-30 独立 review）。
fn is_fsmonitor_daemon_path(s: &str) -> bool {
    const DAEMON: &str = "fsmonitor--daemon";
    let Some(i) = s.find("/.git/") else {
        return false;
    };
    let rest = &s[i + "/.git/".len()..];
    if rest.starts_with(DAEMON) {
        return true;
    }
    rest.strip_prefix("worktrees/")
        .and_then(|r| r.split_once('/'))
        .is_some_and(|(_, inner)| inner.starts_with(DAEMON))
}

/// 判断一个文件事件是否值得触发刷新。
///
/// 注意：路径要先归一化成正斜杠——Windows 上 notify 给出的是
/// `C:\repo\.git\index`，直接匹配 `/.git/` 永远不成立。
pub fn is_relevant(repo: Option<&git2::Repository>, root: &Path, target: &Path) -> bool {
    is_relevant_with(repo, None, root, target)
}

/// `own`：监听线程带上它，index 没变时就不重读。
fn is_relevant_with(
    repo: Option<&git2::Repository>,
    own: Option<&OwnWritePaths>,
    root: &Path,
    target: &Path,
) -> bool {
    let s = target.to_string_lossy().replace('\\', "/");
    if s.contains("/.git/") || s.ends_with("/.git") {
        // 同步锁是例外：另一个进程开始 / 结束同步时，界面要跟着挂上 / 撤掉横幅
        // （spec §5.1）。混在下面的 `*.lock` 噪声里一并吞掉的话，横幅要等工作区
        // 碰巧有别的变动才会更新。界面自己探测它不产生事件，见
        // `probing_the_sync_lock_does_not_trigger_a_refresh`，所以不会形成刷新回路。
        if target.file_name() == Some(std::ffi::OsStr::new(svn_lock::LOCK_FILE)) {
            return true;
        }
        // TortoiseSVN 钩子刚写进收件箱的事件（事故分析 6.12；分析 §6.13.6）：提交 / 更新刚做完，
        // 前端收到 repo-changed 就比 wc.db 戳、跑第二档，判定前进了就自动跟进，不用等下一次焦点。
        // 只认做完了的那两种（文件名 `<at>-<pid>-<kind>.json`，见 `tsvn_inbox::write_event`）：
        // `pre_commit` 在提交开始时写，那时去检测只会撞上被锁的工作副本（review 低-1）；钩子先写的
        // `.tmp` 也不算。跟进收尾清收件箱时 watcher 挂着（`with_watch_suspended`），最多在恢复后
        // 多一轮刷新，那时判定已是 InSync，不会再跟进
        if s.contains(INBOX_EVENTS)
            && (s.ends_with("-post_commit.json") || s.ends_with("-post_update.json"))
        {
            return true;
        }
        // 失焦快照（`svn_follow_mark`）是客户端自己写的线索，每次切窗口写一次，放过去
        // 就是每次切窗口多一轮全量刷新。里面的内容不影响任何面板
        if s.contains("/.git/mygitclient/") || s.ends_with("/.git/mygitclient") {
            return false;
        }
        // fsmonitor daemon 的 cookie（决策日志 2026-11-30 T1）：仓库开了 `core.fsmonitor` 时，每条经 daemon 的
        // git 查询都会建又删一个 cookie，刷新本身就在查（`check_merge_drivers` 的 `ls-files`），放过去就是
        // 刷新 → cookie → 再刷新的回路。daemon 的状态不影响任何面板；linked worktree 的 gitdir 也在 `.git` 下
        if is_fsmonitor_daemon_path(&s) {
            return false;
        }
        // SVN 历史缓存和它的临时文件（`svn_log_cache`，2026-11-30 T2）：只给历史面板用，写它的那次调用
        // 自己会更新面板
        if s.contains("/.git/mygitclient-svnlog.") {
            return false;
        }
        // 每个 revision 改了哪些文件（`svn_rev_cache`）：看一个没看过的 revision 就写一次，只给详情用
        if s.contains("/.git/mygitclient-svnrevs/") || s.ends_with("/.git/mygitclient-svnrevs") {
            return false;
        }
        // git 内部的**目录**本身不带信息（决策日志 2026-11-22 T1）：`.git` 下建了又删一个临时文件
        // （git 的 index.lock、本应用的临时索引），Windows 会对所在目录报一次 Modify，哪怕什么都没改。
        // 一条只读的 `git status` 就有一次（`an_idle_git_status_does_not_wake_a_refresh`）。真有改动时
        // 被改的文件（index、HEAD、refs/…）总有自己那条路径的事件，所以丢掉目录事件不漏刷新。
        // 删掉的目录查不到类型，按文件处理，照常刷新
        if target.is_dir() {
            return false;
        }
        // git 内部：锁文件和对象库写入是高频噪声，refs / HEAD / index 才有意义
        return !(s.ends_with(".lock") || s.contains("/.git/objects/"));
    }
    // 工作区：跳过被忽略的路径（node_modules、target、dist 等），除非它被跟踪着
    match repo {
        Some(r) => target
            .strip_prefix(root)
            .map(|rel| !is_ignored(r, rel).unwrap_or(false) || is_tracked(r, own, rel, target))
            .unwrap_or(true),
        None => true,
    }
}

/// 被忽略的路径是不是仍被 git 跟踪（`add -f` 过，或先提交后加的规则），它的改动照样出现在 status 里。
///
/// 目录还在时不看里面有没有被跟踪的文件：往里写一个日志，Windows 也会给目录本身报一次 Modify，算进来
/// 就又是一写日志就刷新；真有被跟踪的文件变了，它有自己那条事件。代价是把这样一个目录整个改名**挪回来**
/// 时不刷新（只报目录这一条），要等下一次别的变动。目录没了才看：改名挪走同样只报目录这一条。
///
/// 只对被忽略的路径调用。index 读不了就当作被跟踪，宁可多刷新一次。
fn is_tracked(
    repo: &git2::Repository,
    own: Option<&OwnWritePaths>,
    rel: &Path,
    target: &Path,
) -> bool {
    let Ok(mut index) = repo.index() else {
        return true;
    };
    let fresh = match own {
        Some(o) => o.refresh(&mut index),
        None => index.read(false),
    };
    if fresh.is_err() {
        return true;
    }
    let rel = rel.to_string_lossy().replace('\\', "/");
    // 0 是平常的条目，1–3 是冲突着的
    if (0..=3).any(|stage| index.get_path(Path::new(&rel), stage).is_some()) {
        return true;
    }
    target.symlink_metadata().is_err() && index.find_prefix(format!("{rel}/")).is_ok()
}

/// 监听线程报告的事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// 仓库变了，该刷新了（已去抖，挂起期间不报）
    Changed,
    /// 监听出错，但还在继续（例如工作区之外的 git 目录挂不上）
    Error(String),
    /// 监听没能开始（建不了 watcher、根目录挂不上），线程随即退出，不会再有报告
    Stopped(String),
}

/// 一条正在跑的监听，丢掉它就停。
///
/// 丢掉时**不等**线程退出：正好到点的那一次仍可能在之后回调，调用方要自己认出过期的报告
/// （例如让回调带上仓库路径）。
#[must_use = "丢掉它监听就停了"]
pub struct RepoWatch {
    stop: Arc<AtomicBool>,
}

impl RepoWatch {
    /// 开一条线程监听 `path`。`on_event` 在那条线程上调用，不要在里面做重活；
    /// 它 panic 的话监听就没了，句柄上看不出来。
    ///
    /// 返回时目录还没挂好，挂好之前的改动收不到。
    pub fn start(path: &str, on_event: impl Fn(WatchEvent) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let path = path.to_string();
        let flag = stop.clone();
        std::thread::spawn(move || run(&path, &flag, on_event));
        Self { stop }
    }
}

impl Drop for RepoWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run(path: &str, stop: &AtomicBool, on_event: impl Fn(WatchEvent)) {
    let key = normalize(path);
    let (tx, rx) = std::sync::mpsc::channel::<std::result::Result<Event, notify::Error>>();
    let mut watcher: RecommendedWatcher = match RecommendedWatcher::new(
        move |res| {
            let _ = tx.send(res);
        },
        Config::default().with_poll_interval(Duration::from_millis(500)),
    ) {
        Ok(w) => w,
        Err(e) => {
            on_event(WatchEvent::Stopped(e.to_string()));
            return;
        }
    };

    let root = PathBuf::from(path);
    // 只在两处用：监听目标展开（linked worktree 的 git 元数据在工作区根之外，
    // 必须一并挂监听，否则外部 commit 收不到事件）和 ignore 规则判断。
    // 打不开就退化成「只盯根目录、所有事件都相关」。
    let repo = git2::Repository::open(&root).ok();
    for target in crate::engine::watch::watch_targets(&root, repo.as_ref()) {
        if let Err(e) = watcher.watch(&target, RecursiveMode::Recursive) {
            // 根目录挂不上就没有继续的意义；额外的 git 目录挂不上时
            // 保留其余监听，部分覆盖好过没有。
            if target == root {
                on_event(WatchEvent::Stopped(e.to_string()));
                return;
            }
            on_event(WatchEvent::Error(e.to_string()));
        }
    }

    // 认「自己写的 index」用，见 `OwnWritePaths`。打不开仓库时为空：什么都不豁免
    let own_paths = repo.as_ref().map(OwnWritePaths::of);
    // 攒着的变化里有一定要刷新的
    let mut pending = false;
    // 攒着的「自己写 index 也会碰到的路径」里最早那条到达的时刻：到点核对再决定
    let mut own_only_since: Option<Instant> = None;
    let mut last_change = Instant::now();
    // 性能记录模式下，这一批里第一条起作用的路径（`cause_record`）：一定要刷新的优先，
    // 没有时取第一条 index 一类的。不开记录时不攒，免得每个事件多一次分配
    let perf_on = crate::engine::perf::enabled();
    if perf_on {
        let kind = repo.as_ref().map(repo_fsmonitor).unwrap_or("unknown");
        crate::engine::perf::record(&watch_start_record(kind));
    }
    let mut cause: Option<PathBuf> = None;
    let mut own_cause: Option<PathBuf> = None;
    // 这一批里有没有挂起期间收到的相关事件（`cause_record` 的 `duringSuspend`）。同样只在记录模式下看
    let mut during_suspend = false;
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match rx.recv_timeout(TICK) {
            Ok(Ok(event)) => {
                for p in &event.paths {
                    let wake = classify(repo.as_ref(), &root, own_paths.as_ref(), p);
                    if perf_on && wake != Wake::No && !during_suspend {
                        during_suspend = is_watch_suspended(path);
                    }
                    match wake {
                        Wake::No => continue,
                        Wake::IfNotOwn => {
                            own_only_since.get_or_insert_with(Instant::now);
                            if perf_on && own_cause.is_none() {
                                own_cause = Some(p.clone());
                            }
                        }
                        Wake::Yes => {
                            pending = true;
                            if perf_on && cause.is_none() {
                                cause = Some(p.clone());
                            }
                        }
                    }
                    last_change = Instant::now();
                }
            }
            Ok(Err(e)) => {
                on_event(WatchEvent::Error(e.to_string()));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if (pending || own_only_since.is_some()) && last_change.elapsed() >= DEBOUNCE {
            // 只有 index 一类的变化时到这时才核对：去抖之后 Stage 命令多半已经结束、指纹已经记下。
            // 还没结束就留着，下一个 tick 再看
            if let (false, Some(since), Some(own)) = (pending, own_only_since, &own_paths) {
                match own_write_verdict(&key, &own.index, since) {
                    OwnVerdict::Pending => continue,
                    OwnVerdict::Own => {
                        own_only_since = None;
                        own_cause = None;
                        during_suspend = false;
                        continue;
                    }
                    OwnVerdict::NotOwn => {}
                }
            }
            pending = false;
            own_only_since = None;
            let woke_by = cause.take().or(own_cause.take());
            own_cause = None;
            let batch_during_suspend = std::mem::take(&mut during_suspend);
            // 到点时还挂着就**丢弃**这一批，不攒到恢复：同步结束时调用方会主动发一次，
            // 攒着只会在恢复的瞬间连发几百条。到点时已恢复的照常发，哪怕事件是挂起期间收到的
            // （`batch_during_suspend`，只记录、不改行为：决策日志 2026-11-30 T3）
            if !is_watch_suspended(path) {
                on_event(WatchEvent::Changed);
                if let Some(p) = woke_by {
                    crate::engine::perf::record(&cause_record(&p, batch_during_suspend));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        classify, is_relevant, normalize, own_write_verdict, OwnIndexWrite, OwnVerdict,
        OwnWritePaths, Wake,
    };
    use crate::engine::svn_lock;
    use std::path::PathBuf;

    /// 带一个空 `.git/` 的临时工作副本。`is_relevant` 只看路径形状，不需要真仓库。
    fn wc() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        (dir, root)
    }

    /// 一个真的仓库（带一个空 index）：`own_write_paths` 要从 libgit2 拿 gitdir / commondir，
    /// 指纹要从真的 index 文件取。
    fn real_repo() -> (tempfile::TempDir, PathBuf, git2::Repository) {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        let repo = git2::Repository::init(&root).unwrap();
        repo.index().unwrap().write().unwrap();
        (dir, root, repo)
    }

    #[test]
    fn directory_events_inside_the_git_dir_do_not_wake_a_refresh() {
        // 2026-11-21 使用报告 §2.1 的排查（决策日志 T1）：`.git` 下建了又删一个临时文件
        // （git 的 index.lock、本应用的临时索引），Windows 会对**目录本身**报一次 Modify。
        // 目录事件不带信息：真有改动时，被改的那个文件总有自己那条路径的事件
        let (_d, root, repo) = real_repo();
        std::fs::create_dir_all(root.join(".git/refs/heads")).unwrap();
        std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
        for dir in [".git", ".git/hooks", ".git/refs/heads", ".git/objects"] {
            assert!(
                !is_relevant(Some(&repo), &root, &root.join(dir)),
                "{dir} 是目录，不该叫醒刷新"
            );
        }
        for file in [
            ".git/index",
            ".git/HEAD",
            ".git/refs/heads/main",
            ".git/packed-refs",
        ] {
            assert!(
                is_relevant(Some(&repo), &root, &root.join(file)),
                "{file} 照常要刷新"
            );
        }
        // 工作区里的目录不受影响：新建一个目录（里面还没有文件）也要显示出来
        std::fs::create_dir_all(root.join("src")).unwrap();
        assert!(is_relevant(Some(&repo), &root, &root.join("src")));
    }

    /// 实测（2026-11-22）：索引已是最新时，`git status` 仍会建了又删 `.git/index.lock`，留下一条
    /// `.git` 目录的 Modify。外部工具（IDE 的 git 插件）每次刷新都这样，本应用不能把它当成仓库变了。
    #[cfg(windows)]
    #[test]
    fn an_idle_git_status_does_not_wake_a_refresh() {
        use notify::{Config, RecommendedWatcher, RecursiveMode, Watcher};
        use std::process::Command;
        use std::time::{Duration, Instant};

        let (_d, root, _) = real_repo();
        let git = |args: &[&str]| {
            assert!(Command::new("git")
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap()
                .status
                .success());
        };
        std::fs::write(root.join("a.txt"), "1\n").unwrap();
        git(&["add", "."]);
        git(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=T",
            "commit",
            "-qm",
            "base",
        ]);
        // 文件与 index 落在同一秒时 git 认为它「racily clean」，之后每次 status 都会重写 index
        // （真改动，不归这条测试管）。等过这一秒再刷新一次 stat，之后的 status 就不再写 index
        std::thread::sleep(Duration::from_millis(2100));
        git(&["status", "--porcelain"]);
        let repo = git2::Repository::open(&root).unwrap();
        let own = super::OwnWritePaths::of(&repo);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = RecommendedWatcher::new(
            move |res: notify::Result<notify::Event>| {
                let _ = tx.send(res);
            },
            Config::default(),
        )
        .unwrap();
        w.watch(&root, RecursiveMode::Recursive).unwrap();
        let collect = |d: Duration| {
            let end = Instant::now() + d;
            let mut seen = Vec::new();
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                match rx.recv_timeout(left) {
                    Ok(Ok(ev)) => {
                        for p in ev.paths {
                            let wake = classify(Some(&repo), &root, Some(&own), &p);
                            if wake != Wake::No {
                                seen.push((p, wake));
                            }
                        }
                    }
                    Ok(Err(e)) => panic!("watcher 报错：{e}"),
                    Err(_) => break,
                }
            }
            seen
        };
        let _ = collect(Duration::from_millis(1500));
        for _ in 0..3 {
            git(&["status", "--porcelain"]);
        }
        let seen = collect(Duration::from_millis(1000));
        assert!(seen.is_empty(), "空闲的 git status 叫醒了刷新：{seen:?}");

        // 对照：真改了 index，照常要看见
        std::fs::write(root.join("a.txt"), "2\n").unwrap();
        git(&["add", "a.txt"]);
        let seen = collect(Duration::from_millis(1000));
        assert!(
            seen.iter().any(|(p, _)| p.ends_with(".git/index")),
            "git add 改了 index 却没看见：{seen:?}"
        );
    }

    #[test]
    fn fsmonitor_daemon_files_do_not_wake_a_refresh() {
        // 2026-11-30 性能分析：带 cause 的 repo-changed 里 87%（11-27 那份 98.6%）来自
        // `.git/fsmonitor--daemon/cookies/*`。cookie 是文件事件，目录过滤（11-22 T1）挡不住
        let (_d, root, repo) = real_repo();
        let git = root.join(".git");
        let daemon = git.join("fsmonitor--daemon");
        std::fs::create_dir_all(daemon.join("cookies")).unwrap();
        for p in [
            daemon.join("cookies").join("12345-0"),
            daemon.clone(),
            daemon.join("cookies"),
            // 非 Windows 上 daemon 的 socket 也在 `.git` 下
            git.join("fsmonitor--daemon.ipc"),
            // linked worktree 的 gitdir 在主仓库 `.git/worktrees/<名字>/` 下，cookie 也写在那里
            git.join("worktrees")
                .join("wt")
                .join("fsmonitor--daemon")
                .join("cookies")
                .join("1-0"),
        ] {
            assert!(!is_relevant(Some(&repo), &root, &p), "{}", p.display());
        }
        // 只认 gitdir 那一层的 daemon 目录：分支名里碰巧带这几个字的 ref、reflog 照常刷新（独立 review nit）
        for file in [
            "index",
            "HEAD",
            "refs/heads/x",
            "refs/heads/fix/fsmonitor--daemon",
            "logs/refs/heads/fix/fsmonitor--daemon",
            "worktrees/wt/HEAD",
        ] {
            assert!(is_relevant(Some(&repo), &root, &git.join(file)), "{file}");
        }
        // 工作区里同名的东西不受影响
        let mine = root.join("fsmonitor--daemon").join("cookies").join("a.txt");
        assert!(is_relevant(None, &root, &mine));
    }

    /// 实测（2026-11-30）：`core.fsmonitor=true` 时，每次刷新都跑的 `check_merge_drivers`
    /// （`ls-files -z`、`check-attr --stdin`）会让 daemon 建又删一个 cookie。放它过去就是
    /// 刷新 → cookie → 300ms 后再刷新，一直转下去。
    #[cfg(windows)]
    #[test]
    fn git_queries_through_fsmonitor_do_not_wake_a_refresh() {
        use notify::{Config, RecommendedWatcher, RecursiveMode, Watcher};
        use std::io::Write;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let (_d, root, _) = real_repo();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}：{out:?}");
        };
        std::fs::write(root.join("a.txt"), "1\n").unwrap();
        git(&["add", "."]);
        git(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=T",
            "commit",
            "-qm",
            "base",
        ]);
        git(&["config", "core.fsmonitor", "true"]);
        // 测试结束（含失败）一定停掉 daemon：它拿着目录句柄，临时目录删不掉
        struct StopDaemon(PathBuf);
        impl Drop for StopDaemon {
            fn drop(&mut self) {
                let _ = Command::new("git")
                    .current_dir(&self.0)
                    .args(["fsmonitor--daemon", "stop"])
                    .output();
            }
        }
        let _stop = StopDaemon(root.clone());
        // 起 daemon；racily clean 的道理同 `an_idle_git_status_does_not_wake_a_refresh`
        git(&["status", "--porcelain"]);
        // daemon 起得慢、或这台机器的 git / 卷不支持（网络盘、FAT）时不报红：那是环境，不是被测代码
        // （独立 review nit）。等它起来再测，起不来就跳过并说明
        let daemon_up = || {
            Command::new("git")
                .current_dir(&root)
                .args(["fsmonitor--daemon", "status"])
                .output()
                .is_ok_and(|o| o.status.success())
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !daemon_up() {
            if Instant::now() >= deadline {
                eprintln!("跳过：fsmonitor daemon 没起来（git 或所在卷不支持），这条测试量不到");
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        std::thread::sleep(Duration::from_millis(2100));
        git(&["status", "--porcelain"]);

        let repo = git2::Repository::open(&root).unwrap();
        let own = super::OwnWritePaths::of(&repo);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = RecommendedWatcher::new(
            move |res: notify::Result<notify::Event>| {
                let _ = tx.send(res);
            },
            Config::default(),
        )
        .unwrap();
        w.watch(&root, RecursiveMode::Recursive).unwrap();
        // (所有路径, 起作用的路径)
        let collect = |d: Duration| {
            let end = Instant::now() + d;
            let (mut all, mut woke) = (Vec::new(), Vec::new());
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                match rx.recv_timeout(left) {
                    Ok(Ok(ev)) => {
                        for p in ev.paths {
                            let wake = classify(Some(&repo), &root, Some(&own), &p);
                            if wake != Wake::No {
                                woke.push((p.clone(), wake));
                            }
                            all.push(p);
                        }
                    }
                    Ok(Err(e)) => panic!("watcher 报错：{e}"),
                    Err(_) => break,
                }
            }
            (all, woke)
        };
        let _ = collect(Duration::from_millis(1500));
        for _ in 0..3 {
            git(&["ls-files", "-z"]);
            let mut child = Command::new("git")
                .current_dir(&root)
                .args(["check-attr", "--stdin", "-z", "merge"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(b"a.txt\0").unwrap();
            assert!(child.wait().unwrap().success());
        }
        let (all, woke) = collect(Duration::from_millis(1500));
        // 前提：daemon 真的在写 cookie。没看到的话下面的结论没有意义
        assert!(
            all.iter()
                .any(|p| p.to_string_lossy().contains("fsmonitor--daemon")),
            "没看到 cookie 事件，fsmonitor daemon 没起来？{all:?}"
        );
        assert!(woke.is_empty(), "经 fsmonitor 的查询叫醒了刷新：{woke:?}");
    }

    #[test]
    fn the_svn_log_cache_does_not_wake_a_refresh() {
        // 2026-11-30 性能分析：`svn_fetch_log` 写完缓存后多了一轮约 4 秒的全量刷新。缓存只给历史面板用，
        // 写它的就是刚拉完历史、自己会更新面板的那次调用
        let (_d, root) = wc();
        let repo = root.to_str().unwrap();
        let cache = crate::engine::svn_log_cache::cache_path(repo);
        let tmp = cache.with_file_name("mygitclient-svnlog.123.1730000000000000000.tmp");
        // 看一个没看过的 revision 时写的那些也一样
        let revs = crate::engine::svn_rev_cache::cache_dir(repo);
        let of_rev = ["7.json", "7.123.1730000000000000000.tmp"].map(|f| revs.join(f));
        for p in [cache, tmp, revs].into_iter().chain(of_rev) {
            assert!(!is_relevant(None, &root, &p), "{}", p.display());
        }
        // 只挡这一族：同步 journal 仍然相关
        let journal = root.join(".git").join("mygitclient-sync.json");
        assert!(is_relevant(None, &root, &journal));
    }

    #[test]
    fn the_perf_record_names_the_path_that_woke_the_refresh() {
        // 2026-11-21 使用报告 §2.1：现场一秒一轮刷新，日志里看不出是哪个文件在变，只能猜。
        // 每次发 `repo-changed` 都记下这一批里第一条起作用的路径
        let rec = super::cause_record(std::path::Path::new(r"C:\repo\.git\index"), false);
        assert_eq!(rec.kind, "watch");
        assert_eq!(rec.name, "repo-changed cause");
        assert_eq!(rec.meta["path"], r"C:\repo\.git\index");
        assert_eq!(rec.meta["duringSuspend"], false);
    }

    #[test]
    fn the_cause_record_says_when_the_batch_began_while_suspended() {
        // 2026-11-30 核对：挂起期间收到的事件照样攒进这一批，恢复前 300ms 内的最后一条会在恢复后
        // 多发一次 `repo-changed`。现场有没有发生、多不多，靠这个字段数
        let rec = super::cause_record(std::path::Path::new(r"C:\repo\.git\HEAD"), true);
        assert_eq!(rec.meta["duringSuspend"], true);
    }

    #[test]
    fn the_watch_start_record_says_how_fsmonitor_is_configured() {
        // 2026-11-30 性能分析的 H1 要现场仓库开了 `core.fsmonitor` 才成立；日志里没有这一条，
        // 只能事后去现场问。只记种类，不记 hook 的路径
        let rec = super::watch_start_record("daemon");
        assert_eq!(rec.kind, "watch");
        assert_eq!(rec.name, "watch start");
        assert_eq!(rec.meta["fsmonitor"], "daemon");
        assert_eq!(rec.meta.len(), 1, "不带路径：{:?}", rec.meta);
    }

    #[test]
    fn the_repo_fsmonitor_setting_is_read_like_git_reads_it() {
        // 按 git 的布尔规则归类（独立 review nit）：整数非 0 算真，只写键名不写值也算真；
        // 不是布尔的才是 hook 路径。只断言仓库本地设了的值：本地层盖过全局层，
        // 不受开发机全局 `core.fsmonitor` 影响（独立 review important）。没设时的 "unset" 因此不在这里断言
        let (_d, root, _) = real_repo();
        let kind_of = |value: &str| {
            let repo = git2::Repository::open(&root).unwrap();
            repo.config()
                .unwrap()
                .open_level(git2::ConfigLevel::Local)
                .unwrap()
                .set_str("core.fsmonitor", value)
                .unwrap();
            super::repo_fsmonitor(&git2::Repository::open(&root).unwrap())
        };
        for v in ["true", "TRUE", "yes", "on", "1", "2", "-1"] {
            assert_eq!(kind_of(v), "daemon", "{v}");
        }
        for v in ["false", "no", "Off", "0", ""] {
            assert_eq!(kind_of(v), "off", "{v:?}");
        }
        assert_eq!(kind_of("C:/hooks/query-watchman"), "hook");

        // `[core]` 下只写 `fsmonitor`、没有 `=`：git 当真
        let config = root.join(".git").join("config");
        let text = std::fs::read_to_string(&config).unwrap();
        let without: String = text
            .lines()
            .filter(|l| !l.trim_start().starts_with("fsmonitor"))
            .map(|l| format!("{l}\n"))
            .collect();
        std::fs::write(&config, format!("{without}[core]\n\tfsmonitor\n")).unwrap();
        let repo = git2::Repository::open(&root).unwrap();
        assert_eq!(super::repo_fsmonitor(&repo), "daemon");
    }

    #[test]
    fn what_our_own_index_write_touches_is_checked_not_refreshed_outright() {
        // 2026-11-05 排查报告 6.13 方案 B：Stage 之后前端自己会就地刷新；监听再看到 `.git/index`
        // 被改，300ms 后又触发一整轮刷新（状态全量扫描、提交图、stash、svn info……），和前端那轮
        // 抢磁盘和 CPU。index 要先核对是不是自己写的；另外两条是目录，`.git` 下的目录事件
        // 连核对都不用（2026-11-22 T1，`directory_events_inside_the_git_dir_do_not_wake_a_refresh`）
        let (_d, root, repo) = real_repo();
        let own = super::OwnWritePaths::of(&repo);
        let git = root.join(".git");
        assert_eq!(
            classify(Some(&repo), &root, Some(&own), &git.join("index")),
            Wake::IfNotOwn
        );
        for p in [git.clone(), git.join("objects")] {
            assert_eq!(
                classify(Some(&repo), &root, Some(&own), &p),
                Wake::No,
                "{}",
                p.display()
            );
        }
    }

    #[test]
    fn everything_else_still_wakes_a_refresh() {
        // 同一时刻工作区里的保存、别的 git 元数据变化都不能被一起吞掉
        let (_d, root, repo) = real_repo();
        let own = super::OwnWritePaths::of(&repo);
        let git = root.join(".git");
        for p in [
            root.join("a.txt"),
            // 工作区里恰好叫 index / objects 的文件
            root.join("index"),
            root.join("sub").join("index"),
            root.join("objects"),
            git.join("HEAD"),
            git.join("refs").join("heads").join("main"),
            git.join("MERGE_HEAD"),
        ] {
            assert_eq!(
                classify(Some(&repo), &root, Some(&own), &p),
                Wake::Yes,
                "{}",
                p.display()
            );
        }
        // 打不开仓库（没有清单）时不核对任何东西
        assert_eq!(classify(None, &root, None, &git.join("index")), Wake::Yes);
    }

    #[test]
    fn the_check_survives_a_different_spelling_of_the_repo_path() {
        // 事件路径按监听目标的原始写法给，清单来自 libgit2（正斜杠、可能是长名）。
        // 写法不同也要认得出来，否则永远走不到指纹核对
        let (_d, root, repo) = real_repo();
        let own = super::OwnWritePaths::of(&repo);
        let spelled = PathBuf::from(root.to_string_lossy().replace('\\', "/")).join(".git/index");
        assert_eq!(
            classify(Some(&repo), &root, Some(&own), &spelled),
            Wake::IfNotOwn
        );
        #[cfg(windows)]
        {
            let upper = PathBuf::from(root.to_string_lossy().to_uppercase()).join(".git\\index");
            assert_eq!(
                classify(Some(&repo), &root, Some(&own), &upper),
                Wake::IfNotOwn
            );
        }
    }

    #[test]
    fn the_verdict_follows_the_index_fingerprint() {
        use std::time::{Duration, Instant, SystemTime};
        let (_d, root, _repo) = real_repo();
        let raw = root.to_str().unwrap();
        let key = &normalize(raw);
        let index = root.join(".git").join("index");
        let verdict = |since: Instant| own_write_verdict(key, &index, since);
        // 没登记过：不是自己写的
        assert_eq!(verdict(Instant::now()), OwnVerdict::NotOwn);

        // Stage 命令收到的路径写法（分隔符、结尾斜杠、大小写）和 watcher 的不同，也是同一个仓库
        let first = OwnIndexWrite::begin(&format!("{}/", raw.replace('\\', "/")));
        let during = Instant::now();
        assert_eq!(verdict(during), OwnVerdict::Pending);
        // 两次 Stage 重叠：先结束的那次不能让另一次还在写的被当成写完了
        let second = OwnIndexWrite::begin(raw);
        drop(first);
        assert_eq!(verdict(during), OwnVerdict::Pending);
        drop(second);
        // 写完了、index 还是那份：自己写的。事件晚到多久都一样，不靠时间窗口
        assert_eq!(verdict(during), OwnVerdict::Own);
        assert_eq!(
            verdict(Instant::now() + Duration::from_secs(60)),
            OwnVerdict::Own
        );
        let other = &normalize(root.join("elsewhere").to_str().unwrap());
        assert_eq!(own_write_verdict(other, &index, during), OwnVerdict::NotOwn);

        // 攒着的事件比这次写开始得还早：是写之前别人留下的（终端里 `git add -N`、`update-index`），
        // 它的改动已经包含在我们记下的指纹里，比指纹认不出来（第二轮独立 review 第 4 条）
        let before = Instant::now();
        drop(OwnIndexWrite::begin(raw));
        assert_eq!(verdict(before), OwnVerdict::NotOwn);
        assert_eq!(verdict(Instant::now()), OwnVerdict::Own);

        // 之后有人又写了 index（大小变了）：不是自己写的，照常刷新
        let original = std::fs::read(&index).unwrap();
        std::fs::write(&index, [original.as_slice(), b"x"].concat()).unwrap();
        assert_eq!(verdict(Instant::now()), OwnVerdict::NotOwn);
        // 大小一样、只有修改时间变了：同样认出来
        std::fs::write(&index, &original).unwrap();
        let own_write = OwnIndexWrite::begin(raw);
        let since = Instant::now();
        drop(own_write);
        assert_eq!(verdict(since), OwnVerdict::Own);
        let set_mtime = |t: SystemTime| {
            let f = std::fs::OpenOptions::new()
                .write(true)
                .open(&index)
                .unwrap();
            f.set_modified(t).unwrap();
        };
        let recorded = std::fs::metadata(&index).unwrap().modified().unwrap();
        set_mtime(recorded + Duration::from_secs(5));
        assert_eq!(verdict(since), OwnVerdict::NotOwn);
        // 大小、修改时间都一样，只有内容不同（时间戳粗的文件系统上同一个刻度里的两次写）：
        // 靠 index 末尾的校验和认出来（第二轮独立 review 第 5 条）
        let mut changed = original.clone();
        *changed.last_mut().unwrap() ^= 0xff;
        std::fs::write(&index, &changed).unwrap();
        set_mtime(recorded);
        assert_eq!(
            std::fs::metadata(&index).unwrap().len(),
            original.len() as u64
        );
        assert_eq!(verdict(since), OwnVerdict::NotOwn);
    }

    /// 实测：本应用的 Stage / Unstage（`GitBackend` 原样的参数、`OwnIndexWrite` 原样的守卫）在 watcher
    /// 眼里只碰了那三条路径，而且到点核对时认得出是自己写的；之后外部终端里的 `git add` 认得出不是。
    ///
    /// 方案 B 的前提就是这一条。若 git 某天在 `add` / `reset` 时还写了别的相关文件，这里先红，
    /// 而不是界面上悄悄多出一轮刷新。
    #[cfg(windows)]
    #[test]
    fn stage_and_unstage_only_touch_the_index() {
        use crate::vcs::Vcs;
        use notify::{Config, RecommendedWatcher, RecursiveMode, Watcher};
        use std::process::Command;
        use std::time::{Duration, Instant};

        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        let git = |args: &[&str]| {
            assert!(Command::new("git")
                .current_dir(&root)
                .args(args)
                .status()
                .unwrap()
                .success());
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "t@t.com"]);
        git(&["config", "user.name", "T"]);
        std::fs::write(root.join("a.txt"), "1\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "base"]);
        std::fs::write(root.join("a.txt"), "1\n2\n").unwrap();
        std::fs::write(root.join("new.txt"), "n\n").unwrap();

        let repo = git2::Repository::open(&root).unwrap();
        let own = super::OwnWritePaths::of(&repo);
        let key = normalize(root.to_str().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = RecommendedWatcher::new(
            move |res: notify::Result<notify::Event>| {
                let _ = tx.send(res);
            },
            Config::default(),
        )
        .unwrap();
        w.watch(&root, RecursiveMode::Recursive).unwrap();
        // 这批里最早一条「自己写 index 也会碰到的路径」的到达时刻，与 watcher 线程的 `own_only_since` 同义
        let first_candidate = |seen: &[(PathBuf, Wake, Instant)]| {
            seen.iter()
                .find(|(_, w, _)| *w == Wake::IfNotOwn)
                .map(|(_, _, t)| *t)
                .expect("没收到 index 一类的事件")
        };
        // 每条相关路径的分类和到达时刻
        let collect = |d: Duration| -> Vec<(PathBuf, Wake, Instant)> {
            let end = Instant::now() + d;
            let mut seen = Vec::new();
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                match rx.recv_timeout(left) {
                    Ok(Ok(ev)) => {
                        for p in ev.paths {
                            let wake = classify(Some(&repo), &root, Some(&own), &p);
                            if wake != Wake::No {
                                seen.push((p, wake, Instant::now()));
                            }
                        }
                    }
                    Ok(Err(e)) => panic!("watcher 报错：{e}"),
                    Err(_) => break,
                }
            }
            seen
        };
        let _ = collect(Duration::from_millis(500));

        let backend = crate::vcs::git::GitBackend::new(root.to_str().unwrap());
        let paths = vec!["a.txt".to_string(), "new.txt".to_string()];
        for (what, run) in [
            (
                "stage",
                &(|| backend.stage(&paths)) as &dyn Fn() -> crate::error::Result<()>,
            ),
            ("unstage", &|| backend.unstage(&paths)),
        ] {
            // 与 `commands::ops::stage` 相同：命令跑完守卫就 drop，记下指纹
            {
                let _own = OwnIndexWrite::begin(root.to_str().unwrap());
                run().unwrap();
            }
            let seen = collect(Duration::from_millis(1000));
            // 先证明确实看到了 index 的变化，下面的结论才有意义
            assert!(
                seen.iter().any(|(p, _, _)| p.ends_with(".git/index")),
                "{what}：没收到 index 的事件，watcher 没工作？{seen:?}"
            );
            let outside: Vec<_> = seen.iter().filter(|(_, w, _)| *w == Wake::Yes).collect();
            assert!(
                outside.is_empty(),
                "{what} 碰到了清单以外的相关路径：{outside:?}"
            );
            assert_eq!(
                own_write_verdict(&key, &own.index, first_candidate(&seen)),
                OwnVerdict::Own,
                "{what}：到点核对没认出是自己写的"
            );
        }

        // 外部终端里的 `git add`：也只碰这三条路径，但核对时认得出不是自己写的，照常刷新
        git(&["add", "--", "a.txt"]);
        let seen = collect(Duration::from_millis(1000));
        assert!(
            seen.iter().any(|(p, _, _)| p.ends_with(".git/index")),
            "{seen:?}"
        );
        assert_eq!(
            own_write_verdict(&key, &own.index, first_candidate(&seen)),
            OwnVerdict::NotOwn
        );

        // 正对照：工作区的保存一定唤醒
        std::fs::write(root.join("a.txt"), "1\n2\n3\n").unwrap();
        let seen = collect(Duration::from_millis(1000));
        assert!(
            seen.iter()
                .any(|(p, w, _)| p.ends_with("a.txt") && *w == Wake::Yes),
            "正对照失败：工作区的保存没有唤醒刷新：{seen:?}"
        );
    }

    #[test]
    fn the_sync_lock_file_is_relevant() {
        // 另一个进程拿锁（建文件）/ 正常释放（删文件）必须能让界面刷新横幅。
        // 被 `*.lock` 的噪声过滤一并吞掉的话，黄条要等到工作区碰巧有别的变动才更新。
        let (_d, root) = wc();
        let p = svn_lock::lock_path(root.to_str().unwrap());
        assert!(is_relevant(None, &root, &p), "{}", p.display());
    }

    #[test]
    fn git_own_lock_files_are_still_noise() {
        // 例外只开给同步锁一个文件名，git 自己的锁文件照旧过滤。
        let (_d, root) = wc();
        for rel in [
            &[".git", "index.lock"][..],
            &[".git", "HEAD.lock"],
            &[".git", "refs", "heads", "main.lock"],
        ] {
            let p = rel.iter().fold(root.clone(), |acc, c| acc.join(c));
            assert!(!is_relevant(None, &root, &p), "{}", p.display());
        }
    }

    #[test]
    fn the_follow_mark_written_on_blur_is_noise() {
        // 失焦时写快照。放它过去，每次切窗口都会多一轮全量刷新。目录本身的事件也要挡：
        // 第一次写快照时 `.git/mygitclient` 是新建的
        let (_d, root) = wc();
        let repo = root.to_str().unwrap();
        let mark = crate::engine::svn_follow_mark::mark_path(repo);
        for p in [
            mark.clone(),
            mark.with_extension("json.123.0.tmp"),
            mark.parent().unwrap().to_path_buf(),
        ] {
            assert!(!is_relevant(None, &root, &p), "{}", p.display());
        }
        // 只挡这个子目录：同名前缀的 journal 仍然相关
        let journal = root.join(".git").join("mygitclient-sync.json");
        assert!(is_relevant(None, &root, &journal));
    }

    #[test]
    fn a_hook_event_landing_in_the_inbox_wakes_the_check() {
        // 事故分析 6.12：TortoiseSVN 提交 / 更新完，钩子写一条事件，前端马上跑检测、自动跟进。
        // 路径形状取 `tsvn_inbox` 自己的，两边写法一漂移这条就失败
        let (_d, root) = wc();
        let repo = root.to_str().unwrap();
        let dir = crate::engine::tsvn_inbox::inbox_dir(repo);
        for kind in ["post_update", "post_commit"] {
            let p = dir.join(format!("1730000000000-42-{kind}.json"));
            assert!(is_relevant(None, &root, &p), "{}", p.display());
        }
        // 提交刚开始的事件、写到一半的临时文件、目录本身都还不算
        for p in [
            dir.join("1730000000000-42-pre_commit.json"),
            dir.join("1730000000000-42-post_update.json.tmp"),
            dir.clone(),
        ] {
            assert!(!is_relevant(None, &root, &p), "{}", p.display());
        }
    }

    /// 界面探测锁（`probe` 独占打开、`holder` 宽松读）**本身**不能产生相关事件。
    ///
    /// 否则放开过滤之后会形成回路：刷新 → 探测 → 事件 → 再刷新，每 300ms 一轮，
    /// 把整个仓库的面板永远刷下去。
    ///
    /// 末尾的正对照（往锁文件里真写一笔）证明 watcher 确实在工作、且锁文件的
    /// 变动确实会被当成相关——少了它，「没收到事件」可能只是 watcher 没挂上。
    #[cfg(windows)]
    #[test]
    fn probing_the_sync_lock_does_not_trigger_a_refresh() {
        use notify::{Config, RecommendedWatcher, RecursiveMode, Watcher};
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::{Duration, Instant};

        let (_d, root) = wc();
        let root_s = root.to_str().unwrap().to_string();
        let lock = svn_lock::lock_path(&root_s);
        std::fs::write(&lock, br#"{"pid":1,"startedAt":1,"opid":"x"}"#).unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let mut w = RecommendedWatcher::new(
            move |res: notify::Result<notify::Event>| {
                let _ = tx.send(res);
            },
            Config::default(),
        )
        .unwrap();
        w.watch(&root, RecursiveMode::Recursive).unwrap();

        // 收集一段时间内的相关事件路径
        let relevant_within = |d: Duration| -> Vec<PathBuf> {
            let end = Instant::now() + d;
            let mut hits = Vec::new();
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                match rx.recv_timeout(left) {
                    Ok(Ok(ev)) => {
                        hits.extend(ev.paths.into_iter().filter(|p| is_relevant(None, &root, p)))
                    }
                    Ok(Err(e)) => panic!("watcher 报错：{e}"),
                    Err(_) => break,
                }
            }
            hits
        };
        // 丢掉建文件那一刻可能迟到的事件
        let _ = relevant_within(Duration::from_millis(500));

        // 无人持有时探测（独占打开成功那条路）
        for _ in 0..5 {
            let _ = svn_lock::probe(&root_s);
            let _ = svn_lock::holder(&root_s);
        }
        // 有人持有时探测（共享冲突那条路 + 宽松读）
        {
            const FILE_SHARE_READ: u32 = 0x1;
            let _held = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(FILE_SHARE_READ)
                .open(&lock)
                .unwrap();
            for _ in 0..5 {
                assert!(svn_lock::is_held(&root_s), "测试前提：锁此刻应被持有");
                let _ = svn_lock::holder(&root_s);
            }
        }
        let noise = relevant_within(Duration::from_millis(1000));
        assert!(noise.is_empty(), "探测本身产生了相关事件：{noise:?}");

        // 正对照
        std::fs::OpenOptions::new()
            .append(true)
            .open(&lock)
            .unwrap()
            .write_all(b" ")
            .unwrap();
        let hits = relevant_within(Duration::from_millis(3000));
        assert!(
            hits.iter().any(|p| p.file_name() == lock.file_name()),
            "正对照失败：真写锁文件也没收到相关事件（watcher 没工作，或锁文件仍被过滤）"
        );
    }

    /// 起一条真的监听线程，返回收事件的一端。等它把目录挂好再返回：挂好之前的改动本来就收不到。
    fn started(
        root: &std::path::Path,
    ) -> (
        super::RepoWatch,
        std::sync::mpsc::Receiver<super::WatchEvent>,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let watch = super::RepoWatch::start(root.to_str().unwrap(), move |e| {
            let _ = tx.send(e);
        });
        // 不能靠固定等待：不停地碰一个文件，直到收到第一次报告，再等这一批的余波过去
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut n = 0;
        loop {
            assert!(std::time::Instant::now() < deadline, "监听一直没有报告改动");
            n += 1;
            std::fs::write(root.join("warmup.txt"), n.to_string()).unwrap();
            // 比去抖长，否则一直在写、永远静不下来
            if rx.recv_timeout(super::DEBOUNCE * 3).is_ok() {
                break;
            }
        }
        while rx.recv_timeout(super::DEBOUNCE * 3).is_ok() {}
        (watch, rx)
    }

    const LONG: std::time::Duration = std::time::Duration::from_secs(10);
    /// 「没有报告」要等多久才算数：去抖加上两个 tick 之后还有富余
    const QUIET: std::time::Duration = std::time::Duration::from_millis(1500);

    #[test]
    fn a_burst_of_changes_is_not_reported_one_by_one() {
        let (_d, root, _repo) = real_repo();
        let (_watch, rx) = started(&root);
        for i in 0..20 {
            std::fs::write(root.join(format!("f{i}.txt")), "x").unwrap();
        }
        assert_eq!(rx.recv_timeout(LONG), Ok(super::WatchEvent::Changed));
        // 不断言恰好一次：机器忙时两次写之间停顿超过去抖时间，多报一次是对的
        let mut reports = 1;
        while rx.recv_timeout(QUIET).is_ok() {
            reports += 1;
        }
        assert!(reports <= 5, "20 个文件报了 {reports} 次");
    }

    #[test]
    fn nothing_is_reported_while_suspended_and_it_resumes_afterwards() {
        let (_d, root, _repo) = real_repo();
        let (_watch, rx) = started(&root);
        {
            // 写法与监听时不同（正反斜杠），仍要认得是同一个仓库
            let _hold = super::WatchSuspension::new(&root.to_str().unwrap().replace('\\', "/"));
            std::fs::write(root.join("a.txt"), "during").unwrap();
            assert!(rx.recv_timeout(QUIET).is_err(), "挂起期间报了改动");
        }
        // 挂起期间攒下的已经丢弃，由调用方自己补一次刷新
        assert!(
            rx.recv_timeout(QUIET).is_err(),
            "恢复时补发了挂起期间的改动"
        );
        std::fs::write(root.join("a.txt"), "after").unwrap();
        assert_eq!(rx.recv_timeout(LONG), Ok(super::WatchEvent::Changed));
    }

    #[test]
    fn our_own_index_write_is_not_reported() {
        let (_d, root, repo) = real_repo();
        let (_watch, rx) = started(&root);
        let write_index = || {
            let mut index = repo.index().unwrap();
            index.add_path(std::path::Path::new("warmup.txt")).unwrap();
            index.write().unwrap();
        };
        {
            let _own = OwnIndexWrite::begin(root.to_str().unwrap());
            write_index();
        }
        assert!(rx.recv_timeout(QUIET).is_err(), "自己写的 index 报了改动");
        // 对照：没登记的 index 改动照常报
        let mut index = repo.index().unwrap();
        index.clear().unwrap();
        index.write().unwrap();
        assert_eq!(rx.recv_timeout(LONG), Ok(super::WatchEvent::Changed));
    }

    #[test]
    fn writes_under_an_ignored_parent_do_not_wake_a_refresh() {
        // 一小时 1823 次刷新里 1815 次来自这种目录：`!/A/**/` 不能把 `/A/B-*/` 里面的内容放回来
        let (_d, root, repo) = real_repo();
        std::fs::create_dir_all(root.join(".git/info")).unwrap();
        std::fs::write(root.join(".git/info/exclude"), "!/A/**/\n/A/B-*/\n").unwrap();
        std::fs::create_dir_all(root.join("A/B-1/log/debug/case1")).unwrap();
        let png = root.join("A/B-1/log/debug/case1/1.png");
        std::fs::write(&png, "x").unwrap();
        for p in [
            root.join("A/B-1"),
            root.join("A/B-1/log/debug"),
            png.clone(),
        ] {
            assert!(!is_relevant(Some(&repo), &root, &p), "{}", p.display());
        }
        assert!(is_relevant(Some(&repo), &root, &root.join("A/C/sub/a.txt")));
        // 整个目录删掉之后，迟到的事件也一样
        std::fs::remove_dir_all(root.join("A/B-1")).unwrap();
        assert!(!is_relevant(Some(&repo), &root, &png));
    }

    #[test]
    fn a_tracked_file_in_an_ignored_directory_still_wakes_a_refresh() {
        let (_d, root, repo) = real_repo();
        std::fs::create_dir_all(root.join(".git/info")).unwrap();
        std::fs::write(root.join(".git/info/exclude"), "/out/\n").unwrap();
        std::fs::create_dir_all(root.join("out/sub")).unwrap();
        let tracked = root.join("out/sub/kept.txt");
        std::fs::write(&tracked, "1").unwrap();
        std::fs::write(root.join("out/sub/noise.txt"), "1").unwrap();
        // 监听线程先看过一次空的 index，之后别的进程才 `add -f`：缓存要跟着更新
        assert!(!is_relevant(Some(&repo), &root, &tracked));
        {
            let other = git2::Repository::open(&root).unwrap();
            let mut index = other.index().unwrap();
            index
                .add_path(std::path::Path::new("out/sub/kept.txt"))
                .unwrap();
            index.write().unwrap();
        }
        assert!(is_relevant(Some(&repo), &root, &tracked));
        assert!(!is_relevant(
            Some(&repo),
            &root,
            &root.join("out/sub/noise.txt")
        ));
        // 目录还在：往里写一个日志，Windows 也会报目录本身变了，不能算
        assert!(!is_relevant(Some(&repo), &root, &root.join("out/sub")));
        // 整个目录改名挪走时只报目录这一条，里面有被跟踪的文件，要刷新
        std::fs::rename(root.join("out/sub"), root.join("moved")).unwrap();
        assert!(is_relevant(Some(&repo), &root, &root.join("out/sub")));
        assert!(is_relevant(Some(&repo), &root, &tracked));
    }

    /// 别人写日志时每条事件都打开一次 index 的话，git 可能换不掉它（libgit2 打开时不允许删除）。
    /// 这里反过来占住 index 不让别人打开：没变就不该去读，读了会失败、当成被跟踪。
    #[test]
    #[cfg(windows)]
    fn an_unchanged_index_is_not_opened_for_every_ignored_event() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_d, root, repo) = real_repo();
        std::fs::create_dir_all(root.join(".git/info")).unwrap();
        std::fs::write(root.join(".git/info/exclude"), "/out/\n").unwrap();
        repo.index().unwrap().write().unwrap();
        let own = OwnWritePaths::of(&repo);
        let noise = root.join("out/noise.txt");
        assert_eq!(classify(Some(&repo), &root, Some(&own), &noise), Wake::No);
        let _held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(root.join(".git/index"))
            .unwrap();
        assert_eq!(classify(Some(&repo), &root, Some(&own), &noise), Wake::No);
    }

    #[test]
    fn a_file_tracked_later_is_noticed_through_the_watch_state() {
        let (_d, root, repo) = real_repo();
        std::fs::create_dir_all(root.join(".git/info")).unwrap();
        std::fs::write(root.join(".git/info/exclude"), "/out/\n").unwrap();
        std::fs::create_dir_all(root.join("out")).unwrap();
        let kept = root.join("out/kept.txt");
        std::fs::write(&kept, "1").unwrap();
        let own = OwnWritePaths::of(&repo);
        assert_eq!(classify(Some(&repo), &root, Some(&own), &kept), Wake::No);
        let other = git2::Repository::open(&root).unwrap();
        let mut index = other.index().unwrap();
        index
            .add_path(std::path::Path::new("out/kept.txt"))
            .unwrap();
        index.write().unwrap();
        assert_eq!(classify(Some(&repo), &root, Some(&own), &kept), Wake::Yes);
    }

    #[test]
    fn a_busy_ignored_directory_is_not_reported() {
        let (_d, root, _repo) = real_repo();
        std::fs::create_dir_all(root.join(".git/info")).unwrap();
        std::fs::write(root.join(".git/info/exclude"), "!/A/**/\n/A/B-*/\n").unwrap();
        let logs = root.join("A/B-1/log/debug/case1");
        std::fs::create_dir_all(&logs).unwrap();
        let (_watch, rx) = started(&root);
        for i in 0..20 {
            std::fs::write(logs.join(format!("{i}.png")), "x").unwrap();
        }
        assert!(rx.recv_timeout(QUIET).is_err(), "忽略目录里的写入报了改动");
        // 对照：同时监听还活着
        std::fs::write(root.join("a.txt"), "x").unwrap();
        assert_eq!(rx.recv_timeout(LONG), Ok(super::WatchEvent::Changed));
    }

    #[test]
    fn dropping_the_handle_stops_the_reports() {
        let (_d, root, _repo) = real_repo();
        let (watch, rx) = started(&root);
        drop(watch);
        std::fs::write(root.join("a.txt"), "x").unwrap();
        // 线程退出时回调连同发送端一起丢掉，所以等到的是「断开」而不是超时
        assert_eq!(
            rx.recv_timeout(LONG),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn a_path_that_cannot_be_watched_reports_that_it_stopped() {
        let dir = tempfile::TempDir::new().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let gone = dir.path().join("gone");
        let _watch = super::RepoWatch::start(gone.to_str().unwrap(), move |e| {
            let _ = tx.send(e);
        });
        assert!(matches!(
            rx.recv_timeout(LONG),
            Ok(super::WatchEvent::Stopped(_))
        ));
        assert_eq!(
            rx.recv_timeout(LONG),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
