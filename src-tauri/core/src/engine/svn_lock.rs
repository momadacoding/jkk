//! 仓库级跨进程同步锁（spec §5.1、§5.1.1）。
//!
//! # 为什么不能用 `std::sync::Mutex`
//!
//! 它的作用域只到进程边界。本仓库**没有** `tauri-plugin-single-instance`，
//! 同一个工作副本上完全可能开着两个 mygitclient 进程；两个进程各拿各的进程内
//! 锁之后，会同时写 `.git/mygitclient-sync.json`，后写的把前一个的 journal
//! 整个覆盖——被覆盖那一方的 stash OID 全部丢失，等于失去恢复依据。
//!
//! # 判据是「能不能独占打开」，不是「pid 还在不在」
//!
//! spec §5.1.1 原写的是 pid 探测，本实现**有意偏离**。2026-09-25 在 Windows 上
//! 实测：
//!
//! ```text
//! 持锁进程活着     → 独占打开 BLOCKED（raw_os_error() == 32）
//! 持锁进程被杀     → 锁文件仍在，但独占打开 ACQUIRED —— 句柄由操作系统释放了
//! ```
//!
//! 这比 pid 探测强在两处：崩溃安全由操作系统保证（而崩溃正是我们的清理代码跑
//! 不到的情形）；且没有 **pid 复用**问题——一个无关新进程恰好复用了死进程的
//! pid，会让 pid 探测把残锁永远判成「活着」，用户被永久卡死。
//!
//! `pid` / `startedAt` 仍然落盘：§13 要求显示给用户，只是不再用作判据。

use crate::engine::svn_util::now_secs;
use crate::error::{GitError, Result};
use std::collections::HashMap;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock, PoisonError};
use std::time::Duration;

/// 锁文件名。与 journal（`mygitclient-sync.json`）同目录、同前缀，便于人工排查。
///
/// `pub` 是给 `engine::repo_watch` 的：它要把这一个文件从 `.git/*.lock` 的噪声过滤里
/// 豁免出来。
pub const LOCK_FILE: &str = "mygitclient-sync.lock";

/// 持锁者信息。**只用于显示**（§13），不参与存活判定。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockHolder {
    pub pid: u32,
    /// Unix 秒。用于「从什么时候开始」的展示——**不能**拿它当超时判据：
    /// 一次 svn commit 卡在网络上几分钟是正常的（spec §5.1.1）。
    pub started_at: u64,
    pub opid: String,
}

/// `<repo_root>/.git/mygitclient-sync.lock`。
///
/// 直接拼 `.git` 而不是问 `git rev-parse --git-dir`：与邻居 `svn_attributes.rs`
/// 的 `info_dir` 同一约定，且混合仓库的 `.git` 一定是工作副本根下的真实目录
/// （`init_hybrid` 在那里跑的 `git init`，§6.1 的识别也据此）。省掉一次子进程
/// 调用在这里是要紧的：`assert_not_syncing` 会挂在每一个写操作前面。
pub fn lock_path(repo_root: &str) -> PathBuf {
    Path::new(repo_root).join(".git").join(LOCK_FILE)
}

/// 持有中的锁。**靠 `Drop` 释放**，不靠调用点记得删。
///
/// `Debug` 是测试要的：`acquire(...).expect_err(...)` 要求 `Ok` 那一侧可打印。
#[derive(Debug)]
#[must_use = "锁靠 Drop 释放：不绑到一个活到流程结束的名字上，拿到就当场放掉了"]
pub struct SyncLock {
    /// 这个句柄本身就是锁：它一直开着，别人就独占打不开；进程没了，
    /// 操作系统替我们关掉。**不要提前 drop 它**。
    ///
    /// 包成 `Option` 只为了 `Drop` 里能 `take()` 出来先关掉——理由见 `Drop` 的注释。
    file: Option<std::fs::File>,
    path: PathBuf,
}

/// 以「必须能独占」的方式打开一个**已存在**的文件。
///
/// `Ok(_)` ⇒ 没有别的进程持有 ⇒ 是残锁。
/// `Err(32/33)` ⇒ 有人正拿着（`ERROR_SHARING_VIOLATION` / `ERROR_LOCK_VIOLATION`，
/// 与 `engine/file_lock.rs::is_occupied` 同一套判据）。
#[cfg(windows)]
fn exclusive_open(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0) // 不允许任何人同时持有
        .open(path)
}

#[cfg(not(windows))]
fn exclusive_open(path: &Path) -> std::io::Result<std::fs::File> {
    // 类 Unix 上 std 没有跨进程劝告锁，这里拿不到等价语义。
    // 于是**永远报「打得开」**，也就是永远把残锁当成可接管——
    // 由 `is_held` 那边的注释说明这个降级，不在这里假装安全。
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
}

/// 探测结果三态。**「判不出来」必须与「没人持有」分开**（2026-09-25 独立 review）。
///
/// 合成布尔的话只能二选一，而两个方向都错：当成「没人持有」会在一次真实的同步
/// 进行中放行写操作；当成「有人持有」会让接管路径抢走一把可能真有人在用的锁。
/// 分开之后，**守卫**可以保守地关门，**接管**可以保守地不动手。
pub enum Liveness {
    /// 确有进程持有（共享冲突）。
    Held,
    /// 确实没人持有：文件不存在，或独占打得开（= 残锁）。
    Free,
    /// 判不出来。权限、网络盘、ACL 等——不知道就是不知道，不许猜。
    Unknown(std::io::Error),
}

/// 现在是不是真的有进程持有这把锁？
///
/// 注意与「锁文件存不存在」的区别：崩溃之后文件还在，但没人持有（实测）。
///
/// ⚠️ 非 Windows 上拿不到跨进程语义，`exclusive_open` 恒能打开，于是这里恒为
/// `Free`（即「谁都能接管」）。本项目主力平台是 Windows（`AGENTS.md` §10），
/// 与 `file_lock.rs` 的降级方式一致。
pub fn probe(repo_root: &str) -> Liveness {
    let p = lock_path(repo_root);
    if !p.exists() {
        return Liveness::Free;
    }
    match exclusive_open(&p) {
        Ok(_) => Liveness::Free, // 独占拿得到 ⇒ 没人持有 ⇒ 残锁
        Err(e) => match e.raw_os_error() {
            // ERROR_SHARING_VIOLATION / ERROR_LOCK_VIOLATION，
            // 与 `engine/file_lock.rs::is_occupied` 同一套判据。
            Some(32) | Some(33) => Liveness::Held,
            _ => Liveness::Unknown(e),
        },
    }
}

/// 「有人持有吗」的**保守**答案：判不出来时算有人持有。
///
/// 守卫（[`assert_not_syncing`]）和界面显示都用它。拿不准时关门的代价是用户多
/// 等一次、看到一条可能多余的提示；开门的代价是一次真实同步跑到一半被写操作
/// 从中间插进来。两者不对等。
pub fn is_held(repo_root: &str) -> bool {
    !matches!(probe(repo_root), Liveness::Free)
}

/// 只读打开，且**允许**别的进程同时读写。
///
/// 少了「允许写者」这一半就读不到：持锁者是以读写方式开着的，而一个只允许
/// 共享读的打开请求会与它冲突（2026-09-25 实测，`File.ReadAllText` 正是这样
/// 失败的）。
#[cfg(windows)]
fn permissive_open(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)
}

#[cfg(not(windows))]
fn permissive_open(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().read(true).open(path)
}

/// 读持锁者信息。持锁期间也读得到——读的时候**允许**已有的写者存在。
pub fn holder(repo_root: &str) -> Option<LockHolder> {
    let mut f = permissive_open(&lock_path(repo_root)).ok()?;
    let mut s = String::new();
    f.read_to_string(&mut s).ok()?;
    serde_json::from_str(&s).ok()
}

/// 「原子创建且必须不存在」+ 独占共享模式。两件事必须在**同一次**打开里完成：
/// 分成「先 create_new 再重开成独占」的话，中间那条缝足以让另一个进程插进来。
#[cfg(windows)]
fn create_new_exclusive(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 0x1;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        // 允许别人**只读**地看一眼 pid / startedAt（§13 要显示），
        // 但不允许任何人拿到写权限。
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

#[cfg(not(windows))]
fn create_new_exclusive(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
}

/// 拿锁。**别的同步**拿着时立刻失败，不排队（spec §5.1：排队会让用户点了没反应、
/// 几秒后突然生效，比明确报错更糟）。
///
/// 拿到之后**会等**：本进程登记过的后台读（[`background_read`]）做完才返回，最多
/// [`BACKGROUND_READ_DRAIN`]（2026-11-27 事故报告第 ① 条）。等的是已经在跑的只读检测，平时
/// 不到两秒、现场最长 8.8 秒，不是排在另一次同步后面；调用方此刻已在执行自己的命令，界面
/// 显示的是这条命令的进行状态。
pub fn acquire(repo_root: &str, opid: &str) -> Result<SyncLock> {
    let path = lock_path(repo_root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }

    // 先按「必须不存在」创建（§5.1.1 的 O_EXCL / CREATE_NEW 语义）。
    let file = match create_new_exclusive(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // 文件在。真有人拿着，还是上次崩溃留下的？
            match probe_settled(repo_root) {
                Liveness::Held => return Err(busy_error(repo_root)),
                // 判不出来就**不接管**。抢走一把可能真有人在用的锁，比多报一次
                // 「正忙」危险得多（2026-09-25 独立 review N2）。
                Liveness::Unknown(io) => {
                    return Err(GitError::new(
                        "sync_lock_unreadable",
                        format!(
                            "这个工作副本上有一个同步锁文件（{}），但判断不出它是不是\
                             还有人在用（{io}）。为安全起见这次不接管它。\
                             常见成因：文件被设成只读、权限不足、或它在网络盘上。",
                            path.display()
                        ),
                    ))
                }
                Liveness::Free => {}
            }
            // 残锁：接管。§5.1.1 要求接管必须写日志并告知用户。
            log::warn!(
                "接管了一把无人持有的同步锁（上次同步没有正常收尾）：{}，原持有者 {:?}",
                path.display(),
                holder(repo_root)
            );
            std::fs::remove_file(&path)?;
            match create_new_exclusive(&path) {
                Ok(f) => f,
                // 另一个进程在我们删完之后抢先建了——它赢了，如实报「正忙」而不是
                // 把裸 io 错误抛给用户（2026-09-25 独立 review N11）。
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Err(busy_error(repo_root))
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(e) => return Err(e.into()),
    };

    // ⚠️ **先把 guard 建起来，再写元数据。** 顺序反过来的话，写元数据这几步里
    // 任何一个 `?` 早退都会让**文件留在磁盘上而没有 guard 去删它**——下一次
    // `acquire` 于是打出「上次同步没有正常收尾」，又是一条永远为假的告警
    //（2026-09-25 独立 review N1；与 Task 1 修的那个 Drop bug 同一类后果）。
    let mut guard = SyncLock {
        file: Some(file),
        path,
    };

    let meta = LockHolder {
        pid: std::process::id(),
        started_at: now_secs(),
        opid: opid.to_string(),
    };
    // `GitError` **没有** `From<serde_json::Error>`（`error.rs` 只实现了 git2 与
    // io 两种），所以这里必须 `map_err`，不能用 `?`。与 `svn_config::write_config`
    // 同一写法。
    let body = serde_json::to_string(&meta)
        .map_err(|e| GitError::new("svn_lock", format!("锁元数据序列化失败: {e}")))?;
    // 元数据写进句柄本身，不另开一次——另开就要考虑「开不开得了」的分支，
    // 而我们此刻正独占着它。
    let f = guard.file.as_mut().expect("刚建好，一定是 Some");
    f.rewind()?;
    f.write_all(body.as_bytes())?;
    f.flush()?;

    // 锁已经立起来，之后开始的后台读都会被拒；之前开始、还没读完的要等它们做完再动 wc.db。
    // 代数先加：联网途中放开过登记的服务器核对据此认出「这期间有过一次同步」
    bump_sync_generation(repo_root);
    if !wait_for_background_reads(repo_root, BACKGROUND_READ_DRAIN) {
        log::warn!(
            "等后台检测读完 wc.db 超过 {} 秒，不再等，继续同步：{repo_root}",
            BACKGROUND_READ_DRAIN.as_secs()
        );
    }

    Ok(guard)
}

// ═══════════════════════════════════════════════════════════════════════════
// 后台读登记（2026-11-27 事故报告第 ① 条）
//
// 失焦、焦点、定时核对这些后台检测要起 `svn info` / `svn status` 读整个 wc.db。同步里的
// `svn update` 正在写库时撞上它们，等 sqlite 锁超时就报 E200033、跑到一半退出。
//
// 只在命令开头查一次锁不够（独立 review 第 1、2 条）：检测开跑之后才开始的同步照样和它撞上。
// 所以两边都要看得见对方：
//
// - 读：先登记、再探测锁，锁被占就注销并拒绝（[`background_read`]）。
// - 同步：先立锁（锁文件建好、句柄独占）、再等登记数归零（[`acquire`] 末尾）。
//
// **正确性靠这两个先后，不靠 mutex 本身**（第二轮独立 review）：探测在 mutex 外面。登记数在
// mutex 下读写，所以「同步读登记数」与「读登记」有先后；读登记在前，同步就等它；读登记在后，
// 它之后的探测一定晚于同步立锁，看得见。两处先后任何一处倒过来（例如先等再立锁、先探测再
// 登记），都会有一次读两边都没看见对方。
//
// 只管**本进程**的读：另一个 jkk 进程的后台检测登记不到这里，那一侧仍只有命令开头那一次探测。
// ═══════════════════════════════════════════════════════════════════════════

/// 同步拿锁之后最多等后台读多久。现场一次枚举 8.8 秒（平时约 1.3 秒），留出余量。超时就不等了：
/// 卡住的 svn 进程不该让更新永远开不了头，真撞上了，PR 214 也能接住半截的 update。
const BACKGROUND_READ_DRAIN: Duration = Duration::from_secs(30);

/// 一次登记过的后台读。**靠 `Drop` 注销**。
#[derive(Debug)]
pub struct BackgroundRead {
    key: String,
}

impl Drop for BackgroundRead {
    fn drop(&mut self) {
        let (map, done) = background_readers();
        let mut map = map.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = map.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                map.remove(&self.key);
            }
        }
        done.notify_all();
    }
}

fn background_readers() -> &'static (Mutex<HashMap<String, usize>>, Condvar) {
    static READERS: OnceLock<(Mutex<HashMap<String, usize>>, Condvar)> = OnceLock::new();
    READERS.get_or_init(|| (Mutex::new(HashMap::new()), Condvar::new()))
}

/// 同一个仓库的不同写法（反斜杠、末尾分隔符、Windows 上的大小写）归成同一个键：前端传进来的
/// 路径与流程内部用的不一定是同一种写法。
fn reader_key(repo_root: &str) -> String {
    let s = repo_root.replace('\\', "/");
    let s = s.trim_end_matches('/');
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s.to_string()
    }
}

/// 后台检测开始读 wc.db 之前调，返回的登记活多久、同步就等多久。同步进行中报 `sync_in_progress`。
///
/// 只有确认有人持锁（[`Liveness::Held`]）才拒绝，判不出来照常读（独立 review 第 6 条）：写的守卫
/// 拿不准时关门，是因为放进去会写坏一次同步；读这边拿不准时关门，锁文件只要一直判不出来
/// （只读、网络盘），失同步检测就无声地停下、横幅永远不更新。
///
/// 流程自己在锁内读 wc.db 时不要调它：会被自己的锁挡回来。
pub fn background_read(repo_root: &str) -> Result<BackgroundRead> {
    let key = reader_key(repo_root);
    {
        let (map, _) = background_readers();
        *map.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key.clone())
            .or_insert(0) += 1;
    }
    let read = BackgroundRead { key };
    if matches!(probe(repo_root), Liveness::Held) {
        return Err(busy_error(repo_root)); // `read` 在这里 Drop，注销
    }
    Ok(read)
}

fn sync_generations() -> &'static Mutex<HashMap<String, u64>> {
    static GENERATIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    GENERATIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn bump_sync_generation(repo_root: &str) {
    *sync_generations()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(reader_key(repo_root))
        .or_insert(0) += 1;
}

/// 本进程在这个仓库上拿过几次同步锁（第二轮独立 review 第 2 条）。
///
/// 中途放开过登记的后台读（服务器核对的 `svn ls -R`）重新登记时，只看得见**还在跑**的同步；
/// 联网那几秒里开始又结束的同步，要靠前后两次读到的代数不同认出来。只算本进程，与登记同一口径。
pub fn sync_generation(repo_root: &str) -> u64 {
    sync_generations()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&reader_key(repo_root))
        .copied()
        .unwrap_or(0)
}

/// [`probe`]，报「有人持有」时再看几次，给 [`acquire`] 判残锁用（第二轮独立 review 第 4 条）。
///
/// 残锁文件留在磁盘上时，后台检测的 `probe` 会独占打开它几毫秒；`acquire` 恰好在这几毫秒里
/// 探测，就会把这次「更新」误报成「已经有一次同步正在进行」。真有人持锁时多等约 100 毫秒再报，
/// 与 `SyncLock` 的 `Drop` 里重试删文件同一个量级。
fn probe_settled(repo_root: &str) -> Liveness {
    for _ in 0..5 {
        match probe(repo_root) {
            Liveness::Held => std::thread::sleep(Duration::from_millis(20)),
            other => return other,
        }
    }
    probe(repo_root)
}

/// 等这个仓库登记过的后台读全部做完。返回 `false` 表示等到超时。
fn wait_for_background_reads(repo_root: &str, timeout: Duration) -> bool {
    let key = reader_key(repo_root);
    let (map, done) = background_readers();
    let map = map.lock().unwrap_or_else(PoisonError::into_inner);
    let (_map, waited) = done
        .wait_timeout_while(map, timeout, |m| m.get(&key).is_some_and(|n| *n > 0))
        .unwrap_or_else(PoisonError::into_inner);
    !waited.timed_out()
}

/// 写操作的守卫。**拒绝而不是排队**（spec §5.1）。
///
/// 读操作不得调用它：同步期间界面还要照常显示状态，把读也挡掉等于在最需要看清
/// 状况的时候把灯关了。`tests/svn_write_guard.rs` 两个方向都守着。
///
/// # ⚠️ 它也会挡住**持锁者自己**
///
/// 判据是「这把锁在不在」，不是「我是不是持有者」。所以 2c 的 `sync_in` **不能**
/// 拿 `backend_for(..).stash_push(..)` / `.checkout(..)` 去干自己的活——那会被自己
/// 的锁挡回来。它应当直接调 `engine` 层（`run_git`），那一层本来就不经过守卫。
/// 这是有意的：守卫的职责是挡住**界面**发起的写，不是给编排层当便利函数。
pub fn assert_not_syncing(repo_root: &str) -> Result<()> {
    if is_held(repo_root) {
        return Err(busy_error(repo_root));
    }
    Ok(())
}

/// 「已经持续多久」，给人看的（spec §13：显示持锁进程的 pid 与开始时间）。
///
/// 不打印 epoch 秒（2b 第二轮 review R6：原来是「开始于 1757000000」）。
/// 也不打印本地时刻：后端不知道用户的时区习惯，而「持续了多久」恰好是判断
/// 「这是不是一次卡死的同步」唯一需要的信息。
pub fn describe_age(started_at: u64, now: u64) -> String {
    let secs = now.saturating_sub(started_at);
    if secs < 60 {
        "刚刚开始".to_string()
    } else if secs < 3600 {
        format!("已持续 {} 分钟", secs / 60)
    } else {
        format!("已持续 {} 小时", secs / 3600)
    }
}

fn busy_error(repo_root: &str) -> GitError {
    let who = match holder(repo_root) {
        Some(h) => format!(
            "持有者：进程 {}，{}（opid {}）。",
            h.pid,
            describe_age(h.started_at, now_secs()),
            h.opid
        ),
        None => "读不到持有者信息（它可能刚刚开始）。".to_string(),
    };
    GitError::new(
        "sync_in_progress",
        format!("这个工作副本上已经有一次同步正在进行。{who}"),
    )
}

impl Drop for SyncLock {
    fn drop(&mut self) {
        // ⚠️ **必须先关句柄再删文件，顺序不能反。**
        //
        // `Drop::drop` 在字段被释放**之前**运行，所以此刻 `file` 还开着；而我们
        // 拿它时没给 `FILE_SHARE_DELETE`（给了就等于允许别的进程删掉我们正持有
        // 的锁），于是 Windows 上 `remove_file` 会以 ERROR_SHARING_VIOLATION 失败。
        //
        // 2026-09-25 由变异测试抓到：失败被 `let _ =` 吞掉，锁文件于是**永远**
        // 留在磁盘上。功能上不致命（`is_held` 看的是句柄不是文件），但每一次
        // 正常同步结束后都会留下一个残锁，导致下一次 `acquire` 打出
        // 「上次同步没有正常收尾」的警告——一条永远为假的告警，比没有告警更糟。
        drop(self.file.take());
        // 到这里句柄已经关了。仍可能删不掉：UI 正以宽松共享模式读它（`holder()`
        // 没带 FILE_SHARE_DELETE），或 `probe` 正独占打开它。两者都只持有几毫秒，
        // 而 2c 的界面在锁被持有期间每 2 秒轮询一次，撞上是真实会发生的事
        // （2b 第二轮 review R5）。删不掉的后果是下一次 acquire 打出一条假的
        // 「上次同步没有正常收尾」，所以值得等一小会儿；但 Drop 里不能无限等。
        for _ in 0..10 {
            match std::fs::remove_file(&self.path) {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        // 仍然不 unwrap：Drop 里 panic 会在展开途中直接 abort。
    }
}
