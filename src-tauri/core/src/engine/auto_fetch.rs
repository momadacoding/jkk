//! 后台自动 Fetch：打开着的 git 仓库按间隔安静地 fetch，标签上的 ↓N 才是新的。
//!
//! 「该不该跑」全在这里决定，前端每个标签只是每分钟问一次（[`AutoFetcher::check`]）：
//! - 设置关着、仓库没有远程：不跑。
//! - 离上次 fetch 不到一个间隔：不跑。「上次」取本进程上次尝试的时间和 `FETCH_HEAD` 的修改时间
//!   中较晚的那个，所以命令行里、工具栏上刚 fetch 过，都不会马上再连一次远程。自动 fetch 自己
//!   不写 `FETCH_HEAD`（见 [`FETCH_ARGS`]），它的时刻只记在本进程里：重启客户端后的第一次检查会再连一次。
//!   按「尝试」而不是「成功」算：远程连不上时一个间隔才重试一次，不会每分钟敲一次门。
//! - 全进程同一时刻只跑一个；轮不到的这次跳过，下一分钟再问。
//! - 同一仓库有工具栏的 Fetch / Pull / Push 在跑：跳过。反过来工具栏操作开始时会先让自动 fetch
//!   让路（[`AutoFetcher::yield_to_foreground`]）。
//!
//! 同一仓库按 git common dir 认：linked worktree 与主工作区共用远程跟踪分支，一个 fetch 就够了。
//! 间隔再按**远程**分开记：每次只 fetch 当前分支跟踪的那个远程（标签上的 ↓N 只看它），两个 worktree
//! 的分支跟踪不同远程时，一个 fetch 过了不代表另一个也是新的。
//!
//! 不弹窗：[`NON_INTERACTIVE`] 让要凭据的 fetch 直接失败。后台没有人等着输密码，弹一个凭据窗口
//! 每半小时冒一次比失败糟得多。失败原因记下来，悬停标签能看到。

use crate::engine::git_remote;
use crate::error::Result;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::time::{Duration, SystemTime};

/// 后台 fetch 连续多久没有输出就结束。比工具栏的 300 秒短：后台不会有人去处理凭据窗口，
/// 传输只要还在报进度就不受影响。
pub const AUTO_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// 工具栏操作开始时，等同一仓库正在跑的自动 fetch 自己结束的上限；过了就停掉它。
/// 自动 fetch 多半几秒就完，停掉的话 git 可能刚好在写远程跟踪分支，留下 `.lock` 让工具栏那次失败。
const YIELD_WAIT: Duration = Duration::from_secs(10);

/// 停掉自动 fetch 之后等它注销的上限。进程树结束是毫秒级的，这里只是兜底。
const YIELD_KILL_WAIT: Duration = Duration::from_secs(5);

const YIELD_POLL: Duration = Duration::from_millis(50);

/// 后台 fetch 的参数：工具栏的 Fetch 再加三个「没人在场时不许做」。后面跟着 `-- <远程名>`。
///
/// `--no-prune-tags`：用户配了 `fetch.pruneTags` 时，`--prune` 会把远程上没有的 tag 全删掉，包括用户刚打、
/// 还没推的（实测 git 2.51.2，2026-12-16）。自己点的 Fetch 照用户的配置来，后台不替人删。
///
/// `--no-auto-maintenance`：fetch 完 git 会顺带跑 `gc --auto`，在 Windows 上不脱离、就跑在这棵进程树里，
/// 打包时长时间不出声，会被沉默上限或让路结束在半路，下个间隔再来一遍。回收留给用户自己的操作触发。
///
/// `--no-write-fetch-head`（git 2.29 起，本客户端要求 2.36）：
/// git fetch 一开始就建立 / 清空 `FETCH_HEAD`，**失败的也一样**（实测 git 2.51.2，2026-12-16：
/// 传输一失败就留下 0 字节的 `FETCH_HEAD`）。不加的话：后台失败一次就清掉用户上次 fetch 留下的
/// `FETCH_HEAD`；被工具栏停掉的那次也会刷新它的修改时间，被当成「刚 fetch 过」一整个间隔不再试。
/// 加了之后 `FETCH_HEAD` 只反映用户自己（命令行、工具栏）的 fetch，自动 fetch 的时刻记在本进程里。
const FETCH_ARGS: [&str; 6] = [
    "fetch",
    "--progress",
    "--prune",
    "--no-prune-tags",
    "--no-auto-maintenance",
    "--no-write-fetch-head",
];

/// 不许 git 和它起的程序找用户要东西，要就失败：
/// - `GIT_TERMINAL_PROMPT=0`：git 自己不在终端上问用户名密码（git 文档 `git(1)` 环境变量一节）。
/// - `GCM_INTERACTIVE=false`：Git Credential Manager 不弹窗，要交互就报错（GCM 文档
///   `docs/environment.md`，2026-12-16 经 Context7 核对）。
/// - `SSH_ASKPASS_REQUIRE=never`：OpenSSH 不用图形的口令框（OpenSSH 8.4 起的 `ssh(1)`，未逐版本核实）。
///
/// - `GIT_ASKPASS` 设成空：`GIT_TERMINAL_PROMPT` 只管终端，管不住图形的 askpass 程序。git 按
///   `GIT_ASKPASS`、`core.askPass`、`SSH_ASKPASS` 的顺序找，找到空值就停、不再往下，等于三个都关掉
///   （实测 git 2.51.2，2026-12-16）。
pub const NON_INTERACTIVE: [(&str, &str); 4] = [
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_ASKPASS", ""),
    ("GCM_INTERACTIVE", "false"),
    ("SSH_ASKPASS_REQUIRE", "never"),
];

/// 这一次检查做了什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    /// 跑了，成功
    Fetched,
    /// 跑了，失败（原因在 `last_error`）
    Failed,
    /// 设置里关着
    Off,
    /// 没有远程
    NoRemote,
    /// 远程的 fetch refspec 会直接改本地分支或 tag（mirror 之类），后台不碰，见 [`writes_local_refs`]
    LocalRefspec,
    /// 离上次 fetch 不到一个间隔
    NotDue,
    /// 别的仓库的自动 fetch 正在跑，或者这个仓库有工具栏操作在跑；下一分钟再来
    Busy,
    /// 跑到一半被工具栏操作停掉，不算失败，下一分钟再来
    Yielded,
}

/// 回给前端的状态：这一次做了什么，加上这个仓库最近的结果（悬停标签时显示）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoFetchStatus {
    pub outcome: Outcome,
    /// 本进程里最近一次自动 fetch 成功的时刻（Unix 毫秒）
    pub last_success: Option<u64>,
    /// 最近一次自动 fetch 失败的原因；之后成功过就清掉
    pub last_error: Option<String>,
}

/// 一个仓库里一个远程的间隔与最近结果。
#[derive(Default)]
struct Schedule {
    last_attempt: Option<SystemTime>,
    last_success: Option<SystemTime>,
    last_error: Option<String>,
}

/// 一个仓库（git common dir）的状态。
#[derive(Default)]
struct RepoState {
    /// 远程名 → 间隔与结果
    remotes: HashMap<String, Schedule>,
    /// 正在跑的自动 fetch 的停止标志
    running: Option<Arc<AtomicBool>>,
    /// 正在进行的工具栏远程操作有几个
    foreground: usize,
}

/// 自动 fetch 的调度。进程里只有一个（[`global`]）；测试各建各的，互不干扰。
#[derive(Default)]
pub struct AutoFetcher {
    repos: Mutex<HashMap<PathBuf, RepoState>>,
    /// 全进程同一时刻只跑一个自动 fetch
    slot: Mutex<()>,
}

pub fn global() -> &'static AutoFetcher {
    static ONE: OnceLock<AutoFetcher> = OnceLock::new();
    ONE.get_or_init(AutoFetcher::default)
}

/// 同一个仓库的钥匙：git common dir 的规范路径。linked worktree 与主工作区得到同一把；
/// 同一目录换个大小写、换个写法打开也是同一把。
fn repo_key(path: &str) -> Result<PathBuf> {
    let repo = git2::Repository::open(path)?;
    let common = repo.commondir();
    Ok(std::fs::canonicalize(common).unwrap_or_else(|_| common.to_path_buf()))
}

/// 这个 worktree 里用户上一次 fetch 写 `FETCH_HEAD` 的时刻；从没 fetch 过为 `None`。
///
/// 只看本 worktree 自己的（`FETCH_HEAD` 每个 worktree 一份）：别的 worktree 跟踪的可能是另一个远程。
fn fetch_head_time(repo: &git2::Repository) -> Option<SystemTime> {
    std::fs::metadata(repo.path().join("FETCH_HEAD"))
        .ok()?
        .modified()
        .ok()
}

/// 当前分支该 fetch 哪个远程，与不带参数的 `git fetch` 同一个答案：分支跟踪的远程，没有就 `origin`，
/// 再没有而远程只有一个就是它。都不是（含 `branch.<名>.remote` 写成 URL、写成 `.`）为 `None`。
fn remote_to_fetch(repo: &git2::Repository) -> Option<String> {
    let names = repo.remotes().ok()?;
    let names: Vec<&str> = names.iter().flatten().collect();
    let tracked = repo
        .find_reference("HEAD")
        .ok()
        .and_then(|head| head.symbolic_target().map(String::from))
        .and_then(|branch| repo.branch_upstream_remote(&branch).ok())
        .and_then(|name| name.as_str().map(String::from));
    if let Some(name) = tracked.filter(|t| names.contains(&t.as_str())) {
        return Some(name);
    }
    if names.contains(&"origin") {
        return Some("origin".to_string());
    }
    match names.as_slice() {
        [only] => Some((*only).to_string()),
        _ => None,
    }
}

/// 这个远程的 fetch refspec 会不会写到 `refs/remotes/` 以外：`+refs/*:refs/*`（mirror）、
/// `+refs/tags/*:refs/tags/*` 之类。配上 `--prune` 会删掉、强推地改掉用户自己的分支和 tag。
/// 没有目标的（`refs/heads/main`）只进 `FETCH_HEAD`，`^` 开头的是排除，都不写本地。读不出按会写算。
fn writes_local_refs(repo: &git2::Repository, remote: &str) -> bool {
    let Ok(specs) = repo.find_remote(remote).and_then(|r| r.fetch_refspecs()) else {
        return true;
    };
    specs.iter().any(|spec| match spec {
        Some(spec) if spec.starts_with('^') => false,
        Some(spec) => spec
            .split_once(':')
            .is_some_and(|(_, dst)| !dst.is_empty() && !dst.starts_with("refs/remotes/")),
        None => true,
    })
}

fn millis(t: SystemTime) -> u64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 工具栏操作在进行中的凭证。drop 时这个仓库的自动 fetch 恢复可跑。
pub struct ForegroundGuard {
    fetcher: &'static AutoFetcher,
    key: Option<PathBuf>,
}

impl Drop for ForegroundGuard {
    fn drop(&mut self) {
        if let Some(key) = &self.key {
            let mut repos = self.fetcher.lock();
            if let Some(state) = repos.get_mut(key) {
                state.foreground = state.foreground.saturating_sub(1);
            }
        }
    }
}

impl AutoFetcher {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, RepoState>> {
        // 表里只有时间、计数和标志，任何一处 panic 都不会让它处于半改的状态
        self.repos.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn status(&self, key: &PathBuf, remote: &str, outcome: Outcome) -> AutoFetchStatus {
        let repos = self.lock();
        let state = repos.get(key).and_then(|r| r.remotes.get(remote));
        AutoFetchStatus {
            outcome,
            last_success: state.and_then(|s| s.last_success).map(millis),
            last_error: state.and_then(|s| s.last_error.clone()),
        }
    }

    /// 问一次：到期就在当前线程里跑一次 fetch（阻塞到结束），否则马上返回原因。
    /// `interval` 为 `None` 表示设置里关着。
    pub fn check(&self, path: &str, interval: Option<Duration>) -> Result<AutoFetchStatus> {
        self.check_with(path, interval, AUTO_IDLE_TIMEOUT)
    }

    /// [`Self::check`] 的本体，沉默上限由参数给：测试不能等一分钟。
    fn check_with(
        &self,
        path: &str,
        interval: Option<Duration>,
        idle: Duration,
    ) -> Result<AutoFetchStatus> {
        let repo = git2::Repository::open(path)?;
        let key = repo_key(path)?;
        let nothing = |outcome| AutoFetchStatus {
            outcome,
            last_success: None,
            last_error: None,
        };
        let Some(interval) = interval else {
            return Ok(nothing(Outcome::Off));
        };
        let Some(remote) = remote_to_fetch(&repo) else {
            return Ok(nothing(Outcome::NoRemote));
        };
        if writes_local_refs(&repo, &remote) {
            return Ok(nothing(Outcome::LocalRefspec));
        }
        let fetched_at = fetch_head_time(&repo);
        drop(repo);

        let now = SystemTime::now();
        // `_slot` 拿着全局名额直到 fetch 跑完
        let (_slot, flag, previous_attempt) = {
            let mut repos = self.lock();
            let state = repos.entry(key.clone()).or_default();
            let schedule = state.remotes.entry(remote.clone()).or_default();
            let last = schedule.last_attempt.max(fetched_at);
            // 时钟被往回拨时 duration_since 出错，当作「刚 fetch 过」，等时钟追上来
            let due = last.is_none_or(|t| now.duration_since(t).is_ok_and(|d| d >= interval));
            if !due {
                drop(repos);
                return Ok(self.status(&key, &remote, Outcome::NotDue));
            }
            if state.foreground > 0 {
                drop(repos);
                return Ok(self.status(&key, &remote, Outcome::Busy));
            }
            // 确定要跑了才拿全局名额：没到期的检查也去拿的话，一排标签同一秒来问时会把到期的那个挤掉。
            // 拿不到说明别的仓库的自动 fetch 在跑，这次不等。上次 panic 留下的中毒锁照用，
            // 里面没有数据，不照用的话自动 fetch 从此全停
            let slot = match self.slot.try_lock() {
                Ok(slot) => slot,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    drop(repos);
                    return Ok(self.status(&key, &remote, Outcome::Busy));
                }
            };
            let flag = Arc::new(AtomicBool::new(false));
            state.running = Some(flag.clone());
            (slot, flag, schedule.last_attempt.replace(now))
        };

        let mut args = FETCH_ARGS.to_vec();
        args.extend(["--", remote.as_str()]);
        let result = git_remote::run_watched(path, &args, &NON_INTERACTIVE, idle, &flag);
        let outcome = {
            let mut repos = self.lock();
            let state = repos.entry(key.clone()).or_default();
            state.running = None;
            let schedule = state.remotes.entry(remote.clone()).or_default();
            match result {
                Ok(_) => {
                    schedule.last_success = Some(SystemTime::now());
                    schedule.last_error = None;
                    Outcome::Fetched
                }
                // 是工具栏让它停的：不算一次尝试，下一分钟照常再来
                Err(e) if e.code == "git_cancelled" => {
                    schedule.last_attempt = previous_attempt;
                    Outcome::Yielded
                }
                Err(e) => {
                    log::info!("自动 fetch 失败（{path}）：{}", e.message);
                    schedule.last_error = Some(e.message);
                    Outcome::Failed
                }
            }
        };
        Ok(self.status(&key, &remote, outcome))
    }

    /// 用户的操作开始了（工具栏的 Fetch / Pull / Push、删远程分支、删 worktree）：同一仓库之后的自动
    /// fetch 一律跳过；正在跑的那个先等它最多 [`YIELD_WAIT`]，等不到就停掉它。返回的凭证 drop 时恢复。
    ///
    /// `stop` 是这个操作自己的停止标志：等的时候被置上就马上返回，操作反正不做了，不必再等、也不必停掉
    /// 后台那个。
    ///
    /// 打不开仓库（还没校验过的路径、SVN 仓库）时什么都不做：那里也不会有自动 fetch。
    pub fn yield_to_foreground(
        &'static self,
        path: &str,
        stop: Option<&AtomicBool>,
    ) -> ForegroundGuard {
        self.yield_with(path, YIELD_WAIT, stop)
    }

    fn yield_with(
        &'static self,
        path: &str,
        wait: Duration,
        stop: Option<&AtomicBool>,
    ) -> ForegroundGuard {
        let Ok(key) = repo_key(path) else {
            return ForegroundGuard {
                fetcher: self,
                key: None,
            };
        };
        let running = {
            let mut repos = self.lock();
            let state = repos.entry(key.clone()).or_default();
            state.foreground += 1;
            state.running.clone()
        };
        if let Some(flag) = running {
            let stopped = || stop.is_some_and(|s| s.load(Ordering::Relaxed));
            if !self.wait_until_idle(&key, wait, &stopped) && !stopped() {
                log::info!("用户的操作要用 {path}，停掉还在跑的自动 fetch");
                flag.store(true, Ordering::Relaxed);
                self.wait_until_idle(&key, YIELD_KILL_WAIT, &stopped);
            }
        }
        ForegroundGuard {
            fetcher: self,
            key: Some(key),
        }
    }

    /// 等这个仓库的自动 fetch 结束，最多 `wait`，`stopped` 成立时不再等。结束了返回 `true`。
    fn wait_until_idle(&self, key: &PathBuf, wait: Duration, stopped: &dyn Fn() -> bool) -> bool {
        let deadline = std::time::Instant::now() + wait;
        loop {
            if self.lock().get(key).is_none_or(|s| s.running.is_none()) {
                return true;
            }
            if stopped() || std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(YIELD_POLL);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::engine::git_cli::run_git;
    use std::path::Path;
    use std::time::Instant;

    const HOUR: Option<Duration> = Some(Duration::from_secs(3600));
    const NOW: Option<Duration> = Some(Duration::ZERO);

    /// 测试各用各的调度器，不和别的测试抢全局名额。`yield_with` 要 `'static`，泄漏一个就是。
    fn fetcher() -> &'static AutoFetcher {
        Box::leak(Box::default())
    }

    struct Fx {
        _dir: tempfile::TempDir,
        root: std::path::PathBuf,
        repo: String,
    }

    /// 一个有一次提交的仓库，origin 是同目录下的一个裸仓库（真能 fetch 成功）。
    fn fx() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let origin = root.join("origin.git");
        let repo = root.join("r");
        std::fs::create_dir(&repo).unwrap();
        let repo_s = repo.to_str().unwrap().to_string();
        run_git(
            root.to_str().unwrap(),
            &["init", "-q", "--bare", origin.to_str().unwrap()],
        )
        .unwrap();
        run_git(&repo_s, &["init", "-q", "-b", "main"]).unwrap();
        run_git(
            &repo_s,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "a",
            ],
        )
        .unwrap();
        run_git(
            &repo_s,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        )
        .unwrap();
        run_git(&repo_s, &["push", "-q", "origin", "main"]).unwrap();
        Fx {
            _dir: dir,
            root,
            repo: repo_s,
        }
    }

    /// 把 origin 换成 ssh 地址，传输换成一段 shell（理由同 `git_remote` 测试的 `fx`：
    /// `; :` 吞掉 git 接上的参数，`ssh.variant=ssh` 免得 git 先静默探测一遍）。
    fn ssh_origin(repo: &str, script: &str) {
        run_git(
            repo,
            &["remote", "set-url", "origin", "ssh://example.invalid/x.git"],
        )
        .unwrap();
        run_git(repo, &["config", "ssh.variant", "ssh"]).unwrap();
        run_git(
            repo,
            &["config", "core.sshCommand", &format!("{script}; :")],
        )
        .unwrap();
    }

    #[test]
    fn off_and_no_remote_do_nothing() {
        let f = fx();
        let fe = fetcher();
        assert_eq!(fe.check(&f.repo, None).unwrap().outcome, Outcome::Off);
        run_git(&f.repo, &["remote", "remove", "origin"]).unwrap();
        assert_eq!(fe.check(&f.repo, NOW).unwrap().outcome, Outcome::NoRemote);
    }

    #[test]
    fn a_due_repo_is_fetched_then_waits_a_full_interval() {
        let f = fx();
        let fe = fetcher();
        let s = fe.check(&f.repo, HOUR).unwrap();
        assert_eq!(s.outcome, Outcome::Fetched, "{s:?}");
        assert!(s.last_success.is_some());
        assert!(s.last_error.is_none());
        assert!(run_git(&f.repo, &["rev-parse", "--verify", "origin/main"]).is_ok());
        assert_eq!(fe.check(&f.repo, HOUR).unwrap().outcome, Outcome::NotDue);
    }

    /// 命令行里刚 fetch 过（`FETCH_HEAD` 是新的），重启后的第一次检查也不再连远程。
    #[test]
    fn a_recent_command_line_fetch_counts() {
        let f = fx();
        run_git(&f.repo, &["fetch", "-q"]).unwrap();
        let fe = fetcher();
        assert_eq!(fe.check(&f.repo, HOUR).unwrap().outcome, Outcome::NotDue);
        assert_eq!(fe.check(&f.repo, NOW).unwrap().outcome, Outcome::Fetched);
    }

    /// 失败记下原因；间隔按「尝试」算，失败之后也要等满一个间隔才再试。
    #[test]
    fn a_failure_is_remembered_and_not_retried_every_minute() {
        let f = fx();
        ssh_origin(&f.repo, "echo denied-by-test >&2; exit 1");
        let fe = fetcher();
        let s = fe.check(&f.repo, HOUR).unwrap();
        assert_eq!(s.outcome, Outcome::Failed);
        assert!(
            s.last_error.as_deref().unwrap().contains("denied-by-test"),
            "{s:?}"
        );
        let again = fe.check(&f.repo, HOUR).unwrap();
        assert_eq!(again.outcome, Outcome::NotDue);
        assert!(again.last_error.is_some(), "原因留着给悬停看");
    }

    /// 后台 fetch 不许找用户要东西：环境变量真的到了 git 起的传输程序那里。
    #[test]
    fn prompts_are_switched_off() {
        let f = fx();
        ssh_origin(
            &f.repo,
            "echo \"env=$GIT_TERMINAL_PROMPT/$GCM_INTERACTIVE/$SSH_ASKPASS_REQUIRE\" >&2; exit 1",
        );
        let s = fetcher().check(&f.repo, NOW).unwrap();
        assert!(
            s.last_error
                .as_deref()
                .unwrap()
                .contains("env=0/false/never"),
            "{s:?}"
        );
    }

    /// 后台 fetch 不碰 `FETCH_HEAD`：成功、失败都不改用户上次 fetch 留下的内容和时间。
    #[test]
    fn fetch_head_is_left_alone() {
        let f = fx();
        run_git(&f.repo, &["fetch", "-q"]).unwrap();
        let fetch_head = Path::new(&f.repo).join(".git").join("FETCH_HEAD");
        let before = std::fs::read(&fetch_head).unwrap();
        assert!(!before.is_empty());
        let mtime = std::fs::metadata(&fetch_head).unwrap().modified().unwrap();
        let fe = fetcher();
        assert_eq!(fe.check(&f.repo, NOW).unwrap().outcome, Outcome::Fetched);
        ssh_origin(&f.repo, "exit 1");
        assert_eq!(fe.check(&f.repo, NOW).unwrap().outcome, Outcome::Failed);
        assert_eq!(std::fs::read(&fetch_head).unwrap(), before);
        assert_eq!(
            std::fs::metadata(&fetch_head).unwrap().modified().unwrap(),
            mtime
        );
    }

    #[test]
    fn a_silent_fetch_is_ended() {
        let f = fx();
        ssh_origin(&f.repo, "sleep 60");
        let started = Instant::now();
        let s = fetcher()
            .check_with(&f.repo, NOW, Duration::from_millis(1500))
            .unwrap();
        assert_eq!(s.outcome, Outcome::Failed);
        assert!(
            s.last_error.as_deref().unwrap().contains("没有任何输出"),
            "{s:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn only_one_auto_fetch_runs_at_a_time() {
        let f = fx();
        let fe = fetcher();
        let held = fe.slot.lock().unwrap();
        assert_eq!(fe.check(&f.repo, NOW).unwrap().outcome, Outcome::Busy);
        drop(held);
        assert_eq!(fe.check(&f.repo, NOW).unwrap().outcome, Outcome::Fetched);
    }

    /// 没到期的检查不碰全局名额：一排标签同一秒来问时，没到期的不能把到期的那个挤到下一分钟。
    /// 名额被占着也答得出 `NotDue`，就证明它没去拿。
    #[test]
    fn a_check_that_is_not_due_never_takes_the_slot() {
        let f = fx();
        let fe = fetcher();
        assert_eq!(fe.check(&f.repo, HOUR).unwrap().outcome, Outcome::Fetched);
        let _held = fe.slot.lock().unwrap();
        assert_eq!(fe.check(&f.repo, HOUR).unwrap().outcome, Outcome::NotDue);
    }

    /// linked worktree 与主工作区共用远程跟踪分支：算同一个仓库，一个 fetch 过了另一个就不到期。
    #[test]
    fn linked_worktrees_share_one_schedule() {
        let f = fx();
        let wt = f.root.join("wt");
        run_git(
            &f.repo,
            &["worktree", "add", "-q", "-b", "side", wt.to_str().unwrap()],
        )
        .unwrap();
        let wt = wt.to_str().unwrap();
        assert_eq!(repo_key(&f.repo).unwrap(), repo_key(wt).unwrap());
        let fe = fetcher();
        assert_eq!(fe.check(&f.repo, HOUR).unwrap().outcome, Outcome::Fetched);
        assert_eq!(fe.check(wt, HOUR).unwrap().outcome, Outcome::NotDue);
    }

    #[test]
    fn a_running_toolbar_operation_makes_it_skip() {
        let f = fx();
        let fe = fetcher();
        let guard = fe.yield_with(&f.repo, Duration::from_secs(1), None);
        assert_eq!(fe.check(&f.repo, NOW).unwrap().outcome, Outcome::Busy);
        drop(guard);
        assert_eq!(fe.check(&f.repo, NOW).unwrap().outcome, Outcome::Fetched);
    }

    fn start_check(
        fe: &'static AutoFetcher,
        repo: &str,
    ) -> std::thread::JoinHandle<AutoFetchStatus> {
        let repo = repo.to_string();
        std::thread::spawn(move || fe.check(&repo, NOW).unwrap())
    }

    fn wait_running(fe: &AutoFetcher, repo: &str) {
        let key = repo_key(repo).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while fe.lock().get(&key).is_none_or(|s| s.running.is_none()) {
            assert!(Instant::now() < deadline, "自动 fetch 没有开始");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 工具栏操作开始时，正在跑、很快就完的自动 fetch 等它跑完，不打断。
    #[test]
    fn a_short_auto_fetch_is_waited_for() {
        let f = fx();
        ssh_origin(&f.repo, "sleep 1; echo short-one >&2; exit 1");
        let fe = fetcher();
        let run = start_check(fe, &f.repo);
        wait_running(fe, &f.repo);
        let guard = fe.yield_with(&f.repo, Duration::from_secs(8), None);
        let s = run.join().unwrap();
        assert_eq!(s.outcome, Outcome::Failed, "跑完了，不是被停的：{s:?}");
        assert!(s.last_error.as_deref().unwrap().contains("short-one"));
        drop(guard);
    }

    /// 等不到就停掉它，而且这一次不算尝试：工具栏操作结束后下一分钟照常再来。
    #[test]
    fn a_long_auto_fetch_is_stopped_and_retried_later() {
        let f = fx();
        ssh_origin(&f.repo, "sleep 60");
        let fe = fetcher();
        let run = start_check(fe, &f.repo);
        wait_running(fe, &f.repo);
        let started = Instant::now();
        let guard = fe.yield_with(&f.repo, Duration::from_millis(300), None);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "让路要快：{:?}",
            started.elapsed()
        );
        let s = run.join().unwrap();
        assert_eq!(s.outcome, Outcome::Yielded, "{s:?}");
        assert!(s.last_error.is_none(), "被让路不算失败");
        drop(guard);
        ssh_origin(&f.repo, "exit 1");
        assert_eq!(
            fe.check(&f.repo, HOUR).unwrap().outcome,
            Outcome::Failed,
            "被停的那次不算尝试，一小时的间隔也照样到期"
        );
    }

    /// 独立 review 第 6 条：等自动 fetch 让路的那几秒里点了「停止」，马上返回，不等满 10 秒。
    #[test]
    fn stop_cuts_the_wait_short() {
        let f = fx();
        ssh_origin(&f.repo, "sleep 60");
        let fe = fetcher();
        let run = start_check(fe, &f.repo);
        wait_running(fe, &f.repo);
        let stop = AtomicBool::new(true);
        let started = Instant::now();
        let guard = fe.yield_with(&f.repo, Duration::from_secs(8), Some(&stop));
        let took = started.elapsed();
        drop(guard);
        // 收尾：把还挂着的那个停掉，不留进程
        drop(fe.yield_with(&f.repo, Duration::ZERO, None));
        assert_eq!(run.join().unwrap().outcome, Outcome::Yielded);
        assert!(took < Duration::from_secs(2), "点了停止还等了 {took:?}");
    }

    /// 独立 review 第 2 条：用户没推过的 tag 不能被后台 fetch 删掉，哪怕配了 pruneTags。
    #[test]
    fn unpushed_tags_survive_prune_tags_config() {
        for key in ["fetch.pruneTags", "remote.origin.pruneTags"] {
            let f = fx();
            run_git(&f.repo, &["config", key, "true"]).unwrap();
            run_git(&f.repo, &["tag", "local-only"]).unwrap();
            assert_eq!(
                fetcher().check(&f.repo, NOW).unwrap().outcome,
                Outcome::Fetched
            );
            assert_eq!(
                run_git(&f.repo, &["tag"]).unwrap().trim(),
                "local-only",
                "{key}"
            );
        }
    }

    /// 独立 review 第 2 条：refspec 直接写进本地分支或 tag 的仓库，后台不碰。
    #[test]
    fn refspecs_that_write_local_refs_are_left_alone() {
        for spec in [
            "+refs/*:refs/*",
            "+refs/heads/*:refs/heads/*",
            "+refs/tags/*:refs/tags/*",
        ] {
            let f = fx();
            run_git(&f.repo, &["config", "--add", "remote.origin.fetch", spec]).unwrap();
            run_git(&f.repo, &["branch", "mine"]).unwrap();
            run_git(&f.repo, &["tag", "local-only"]).unwrap();
            assert_eq!(
                fetcher().check(&f.repo, NOW).unwrap().outcome,
                Outcome::LocalRefspec,
                "{spec}"
            );
            run_git(&f.repo, &["rev-parse", "--verify", "refs/heads/mine"]).expect(spec);
            run_git(&f.repo, &["rev-parse", "--verify", "refs/tags/local-only"]).expect(spec);
        }
    }

    /// 独立 review 第 3 条：两个 worktree 的分支跟踪不同的远程，各有各的间隔，谁也不能替谁「刚 fetch 过」。
    #[test]
    fn worktrees_tracking_different_remotes_are_both_fetched() {
        let f = fx();
        let origin = f.root.join("origin.git");
        run_git(
            &f.repo,
            &["remote", "add", "second", origin.to_str().unwrap()],
        )
        .unwrap();
        let wt = f.root.join("wt");
        let wt = wt.to_str().unwrap();
        run_git(&f.repo, &["worktree", "add", "-q", "-b", "side", wt]).unwrap();
        run_git(&f.repo, &["config", "branch.side.remote", "second"]).unwrap();
        run_git(&f.repo, &["config", "branch.side.merge", "refs/heads/main"]).unwrap();
        let fe = fetcher();
        assert_eq!(fe.check(&f.repo, HOUR).unwrap().outcome, Outcome::Fetched);
        assert!(run_git(&f.repo, &["rev-parse", "--verify", "second/main"]).is_err());
        assert_eq!(fe.check(wt, HOUR).unwrap().outcome, Outcome::Fetched);
        run_git(&f.repo, &["rev-parse", "--verify", "second/main"]).unwrap();
        assert_eq!(fe.check(wt, HOUR).unwrap().outcome, Outcome::NotDue);
    }

    /// 独立 review 第 4 条：后台 fetch 不触发 `git gc --auto`。`pre-auto-gc` hook 只在 git 判定该回收时跑。
    #[test]
    fn no_garbage_collection_in_the_background() {
        let f = fx();
        for m in ["b", "c", "d"] {
            run_git(
                &f.repo,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-q",
                    "--allow-empty",
                    "-m",
                    m,
                ],
            )
            .unwrap();
            run_git(&f.repo, &["repack", "-q", "-d"]).unwrap();
        }
        run_git(&f.repo, &["config", "gc.autoPackLimit", "1"]).unwrap();
        let mark = f.root.join("gc-ran");
        let hook = Path::new(&f.repo).join(".git/hooks/pre-auto-gc");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        let mark_sh = mark.to_str().unwrap().replace('\\', "/");
        std::fs::write(&hook, format!("#!/bin/sh\necho x > '{mark_sh}'\nexit 1\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(
            fetcher().check(&f.repo, NOW).unwrap().outcome,
            Outcome::Fetched
        );
        assert!(!mark.exists(), "后台 fetch 触发了垃圾回收");
        // 对照：普通 fetch 在同一个仓库里确实会触发，否则上面什么也没测到
        run_git(&f.repo, &["fetch", "-q"]).unwrap();
        assert!(mark.exists(), "对照组没有触发，测试没测到东西");
    }

    /// 独立 review 第 5 条：要密码的 https / http 远程不去叫用户配的图形 askpass 程序。
    #[test]
    fn configured_askpass_programs_are_not_called() {
        use std::io::{Read, Write};
        let f = fx();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x.git", server.local_addr().unwrap());
        std::thread::spawn(move || {
            for conn in server.incoming() {
                let Ok(mut c) = conn else { return };
                let _ = c.read(&mut [0u8; 4096]);
                let _ = c.write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let mark = f.root.join("asked");
        let ask = f.root.join("ask.sh");
        let mark_sh = mark.to_str().unwrap().replace('\\', "/");
        std::fs::write(&ask, format!("#!/bin/sh\necho x > '{mark_sh}'\nexit 1\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ask, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let ask = ask.to_str().unwrap().replace('\\', "/");
        run_git(&f.repo, &["remote", "set-url", "origin", &url]).unwrap();
        run_git(&f.repo, &["config", "credential.helper", ""]).unwrap();
        run_git(&f.repo, &["config", "core.askPass", &ask]).unwrap();
        let s = fetcher().check(&f.repo, NOW).unwrap();
        assert_eq!(s.outcome, Outcome::Failed, "{s:?}");
        assert!(
            s.last_error
                .as_deref()
                .unwrap()
                .contains("could not read Username"),
            "{s:?}"
        );
        assert!(!mark.exists(), "后台 fetch 叫起了 askpass 程序");
    }
}
