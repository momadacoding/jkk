//! 连远程的 git 命令：没动静太久就结束，工具栏的 Fetch / Pull / Push 还能随时停。
//!
//! `run_git` 没有超时。网络卡在半开的 TCP 上、凭据窗口没人理、pre-push hook 卡住时，git 一个字节
//! 都不输出，也永远不退出：工具栏的按钮一直转圈，Tauri 的线程被占着，只能杀掉整个客户端。
//! 实测（2026-12-15，fixture）：ssh 传输挂住时 `git fetch --progress` 的 stdout / stderr 一直是 0 字节。
//!
//! 这里的做法是**看沉默，不看总时长**（[`proc::output_watched`]）：连续 [`REMOTE_IDLE_TIMEOUT`]
//! 没有输出才结束，大仓库 fetch 只要还在报进度就跑多久都行。调用方要给 fetch / pull / push 加
//! `--progress`，否则 stderr 不是终端时 git 不报进度，长时间的传输会被误判成卡住。
//!
//! 两种入口：
//! - [`run_git_remote`]：只有超时，**停不掉**。删分支前的护栏（ls-remote）、删远程分支、推 tag 走这里：
//!   护栏的查询被「停止」打断会让它退回本地信息、放松把关（独立 review 第 2 条），所以不让工具栏的
//!   停止波及它们。
//! - [`RemoteOp`]：一次工具栏操作（一个 Tauri 命令）登记一个停止标志，命令里跑的每条 git 都认它。
//!   [`cancel`] 按仓库路径停。不改 fetch / pull / push 这些 Tauri 命令的参数，前端拿已有的 `path` 就能停。

use crate::engine::git_cli::git_command;
use crate::engine::proc::{self, Watched};
use crate::error::{GitError, Result};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// 远程命令连续多久没有输出就算卡住。
///
/// 与 GitComet 的默认值同一量级（它的文档写 300 秒）。要够长：凭据窗口弹出来，用户要有时间输入；
/// 服务器打包大仓库时进度也会停一阵。
pub const REMOTE_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// 正在跑的工具栏操作：仓库路径 → 各个操作的停止标志。
type Registry = Mutex<HashMap<String, Vec<Arc<AtomicBool>>>>;

fn registry() -> &'static Registry {
    static REG: OnceLock<Registry> = OnceLock::new();
    REG.get_or_init(Default::default)
}

/// 一次能被「停止」的远程操作，对应一个 Tauri 命令（fetch / pull / push）。
///
/// **在命令一进来就登记**，而不是每条 git 起之前：命令在真正起 git 之前还要做能力检查、读 HEAD，
/// pull 失败后还可能自动再拉一次。按每条 git 登记的话，这些空档里点的「停止」找不到登记、悄悄丢掉，
/// 再拉的那一次也换了新标志（独立 review 第 1 条）。一个操作一个标志，停过就一直是停的。
///
/// drop 时注销：不论成败、不论哪条 `?` 早退。
pub struct RemoteOp {
    path: String,
    flag: Arc<AtomicBool>,
    /// 这个操作进行期间，同一仓库的后台自动 fetch 让路（`auto_fetch`）
    _yielded: crate::engine::auto_fetch::ForegroundGuard,
}

impl RemoteOp {
    pub fn begin(path: &str) -> Self {
        let flag = Arc::new(AtomicBool::new(false));
        lock()
            .entry(path.to_string())
            .or_default()
            .push(flag.clone());
        // 先登记停止标志再让路：等自动 fetch 结束的那几秒里点的「停止」也算数
        let yielded = crate::engine::auto_fetch::global().yield_to_foreground(path, Some(&flag));
        Self {
            path: path.to_string(),
            flag,
            _yielded: yielded,
        }
    }

    /// 在这个操作里跑一条连远程的 git：同 [`run_git_remote`]，另外被 [`cancel`] 停下报 `git_cancelled`。
    /// 操作已经被停过时不再起进程，直接报 `git_cancelled`。
    pub fn run(&self, args: &[&str]) -> Result<String> {
        run_watched(&self.path, args, &[], REMOTE_IDLE_TIMEOUT, &self.flag)
    }
}

impl Drop for RemoteOp {
    fn drop(&mut self) {
        let mut reg = lock();
        if let Some(list) = reg.get_mut(&self.path) {
            list.retain(|f| !Arc::ptr_eq(f, &self.flag));
            if list.is_empty() {
                reg.remove(&self.path);
            }
        }
    }
}

/// 表里只有标志，任何一处 panic 都不会让它处于半改的状态，中毒了照用。
fn lock() -> std::sync::MutexGuard<'static, HashMap<String, Vec<Arc<AtomicBool>>>> {
    registry().lock().unwrap_or_else(|e| e.into_inner())
}

/// 停掉 `path` 上正在进行的工具栏远程操作，返回停了几个。没有在进行的就是 0，不算错：
/// 前端据此把「停止」重新变成可点（点得太早，命令还没到后端）。
///
/// 路径按原样比：前端发起命令和点「停止」用的是同一个 `state.path`。
pub fn cancel(path: &str) -> usize {
    let reg = lock();
    let Some(list) = reg.get(path) else {
        return 0;
    };
    for f in list {
        f.store(true, Ordering::Relaxed);
    }
    list.len()
}

/// 这个错误是不是「我们结束了它」（超时或用户停止），而不是 git 自己失败。
///
/// 调用方据此跳过一切「失败了再试一次」的补救：被结束的命令可能做了一半。
pub fn was_ended(err: &GitError) -> bool {
    err.code == "git_timeout" || err.code == "git_cancelled"
}

/// 跑一条连远程的 git 命令：成功返回 stdout，失败把 stderr 包成 GitError。
///
/// 与 [`crate::engine::git_cli::run_git`] 的区别只有一点：沉默超过 [`REMOTE_IDLE_TIMEOUT`] 就结束
/// 整棵进程树，报 `git_timeout`。**停不掉**，要能停的走 [`RemoteOp`]。
pub fn run_git_remote(path: &str, args: &[&str]) -> Result<String> {
    run_git_remote_env(path, args, &[])
}

/// 同 [`run_git_remote`]，额外注入一组环境变量（理由同 [`crate::engine::git_cli::run_git_env`]）。
pub fn run_git_remote_env(path: &str, args: &[&str], envs: &[(&str, &str)]) -> Result<String> {
    let never = AtomicBool::new(false);
    run_watched(path, args, envs, REMOTE_IDLE_TIMEOUT, &never)
}

/// 本体。沉默上限由参数给：测试不能等 5 分钟。后台自动 fetch 也走这里（它有自己的沉默上限与停止标志）。
pub(crate) fn run_watched(
    path: &str,
    args: &[&str],
    envs: &[(&str, &str)],
    idle: Duration,
    cancel: &AtomicBool,
) -> Result<String> {
    let what = describe(args);
    if cancel.load(Ordering::Relaxed) {
        return Err(GitError::new("git_cancelled", cancelled_lead(&what)));
    }
    let mut cmd = git_command(path)?;
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    match proc::output_watched(&mut cmd, idle, cancel)? {
        Watched::Exited(out) if out.status.success() => {
            Ok(String::from_utf8_lossy(&out.stdout).to_string())
        }
        Watched::Exited(out) => Err(GitError::new(
            "git_cli",
            strip_progress(&String::from_utf8_lossy(&out.stderr)),
        )),
        Watched::IdleTimeout(out) => Err(GitError::new(
            "git_timeout",
            ended_message(
                format!(
                    "{what} 连续 {} 秒没有任何输出，已经结束。常见原因：网络卡住、凭据窗口没有处理、\
                     hook 卡住。已经完成的部分不会撤销，继续之前先看一眼仓库的状态。",
                    idle.as_secs()
                ),
                path,
                &out.stderr,
            ),
        )),
        Watched::Cancelled(out) => Err(GitError::new(
            "git_cancelled",
            ended_message(cancelled_lead(&what), path, &out.stderr),
        )),
    }
}

fn cancelled_lead(what: &str) -> String {
    format!(
        "{what} 已停止。已经完成的部分不会撤销（push 可能已经到了远程，pull 可能已经取回），\
         继续之前先看一眼仓库的状态。"
    )
}

/// 被结束的命令可能留下的痕迹，找到就写进报错（独立 review 第 4 条）：pull 在合并、检出途中被结束，
/// 会留下 `index.lock`，或者停在 merge / rebase 中途。之后 Stage、提交都会报 index.lock 存在，
/// 不写明的话用户不知道是这一次留下的。**只报告，不替用户删**：别的 git 进程也可能正持有这把锁。
fn leftovers(path: &str) -> Vec<String> {
    let mut notes = Vec::new();
    if let Ok(repo) = git2::Repository::open(path) {
        // linked worktree 的 index 在它自己的 gitdir 里，`path()` 给的正是那里
        let lock = repo.path().join("index.lock");
        if lock.exists() {
            notes.push(format!(
                "仓库里留着 {}（被结束的 git 没来得及删）。确认没有别的 git 在运行之后，手动删掉它才能继续 Stage、提交。",
                lock.display()
            ));
        }
    }
    if let Ok(state) = crate::engine::repo::state(path) {
        if state != "normal" {
            notes.push(format!(
                "仓库停在 {state} 中途，可以在顶部横幅里继续或放弃。"
            ));
        }
    }
    notes
}

/// 被结束时的报错：说明、留下的痕迹、git 已经说过的话（卡在哪一步常常就写在里面）。
fn ended_message(lead: String, path: &str, stderr: &[u8]) -> String {
    let mut msg = lead;
    for note in leftovers(path) {
        msg.push_str("\n\n注意：");
        msg.push_str(&note);
    }
    let said = strip_progress(&String::from_utf8_lossy(stderr));
    if !said.is_empty() {
        msg.push_str("\n\ngit 已经输出的内容：\n");
        msg.push_str(&said);
    }
    msg
}

/// 报错里怎么称呼这条命令：`git fetch`、`git push`。跳过开头的 `-c k=v` 之类全局选项。
fn describe(args: &[&str]) -> String {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "-c" | "-C" => {
                it.next();
            }
            a if a.starts_with('-') => {}
            a => return format!("git {a}"),
        }
    }
    "git".to_string()
}

/// 去掉 `--progress` 刷出来的进度行，只留真正的消息。
///
/// 进度行靠 `\r` 原地刷新，一行里有几十段；取每行最后一段，再丢掉带 `NN% (a/b)` 的
/// （`Receiving objects: 100% (32/32), done.`）。只认这个形状、不认文字：装了语言包时
/// 文字会变，百分比和括号里的计数不变。
pub fn strip_progress(stderr: &str) -> String {
    stderr
        .split('\n')
        .filter_map(|line| {
            let last = line.rsplit('\r').find(|s| !s.trim().is_empty())?;
            let last = last.trim_end();
            (!is_progress(last)).then_some(last)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 有没有 `<数字>% (<数字>/<数字>)` 这一段。
fn is_progress(s: &str) -> bool {
    let b = s.as_bytes();
    s.match_indices("% (").any(|(i, _)| {
        if i == 0 || !b[i - 1].is_ascii_digit() {
            return false;
        }
        let rest = &s[i + 3..];
        let Some((count, _)) = rest.split_once(')') else {
            return false;
        };
        let Some((done, total)) = count.split_once('/') else {
            return false;
        };
        let digits = |t: &str| !t.is_empty() && t.bytes().all(|c| c.is_ascii_digit());
        digits(done) && digits(total)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn progress_lines_are_dropped_and_messages_kept() {
        // fixture 上 `git fetch --progress` 管道里的真实形状（2026-12-15）：\r 刷新、每行以 done 收尾
        let raw = "remote: Enumerating objects: 32, done.        \n\
                   remote: Counting objects:   3% (1/32)        \rremote: Counting objects: 100% (32/32), done.        \n\
                   Receiving objects:  50% (16/32)\rReceiving objects: 100% (32/32), 600.00 KiB | 1.2 MiB/s, done.\n\
                   fatal: unable to access 'https://example.invalid/x.git/': Could not resolve host\n";
        assert_eq!(
            strip_progress(raw),
            "remote: Enumerating objects: 32, done.\n\
             fatal: unable to access 'https://example.invalid/x.git/': Could not resolve host"
        );
    }

    #[test]
    fn progress_shape_not_wording_decides() {
        assert!(is_progress("接收对象中: 100% (32/32), 完成."));
        assert!(is_progress("remote: Compressing objects:   7% (2/27)"));
        // 消息里出现百分号但不是进度
        assert!(!is_progress("error: 100% (of the) disk used"));
        assert!(!is_progress("hint: use 50% (a/b)"));
        assert!(!is_progress("% (1/2)"));
        assert!(!is_progress(""));
        assert_eq!(strip_progress(""), "");
        assert_eq!(strip_progress("\r\n\r"), "");
    }

    #[test]
    fn only_timeout_and_cancel_count_as_ended_by_us() {
        // pull 据此决定要不要自动重拉：git 自己的失败才可能重拉，被我们结束的绝不
        assert!(was_ended(&GitError::new("git_timeout", "x")));
        assert!(was_ended(&GitError::new("git_cancelled", "x")));
        assert!(!was_ended(&GitError::new("git_cli", "x")));
        assert!(!was_ended(&GitError::new("pull_head_moved", "x")));
    }

    #[test]
    fn command_name_skips_global_options() {
        assert_eq!(describe(&["fetch", "--prune"]), "git fetch");
        assert_eq!(
            describe(&["-c", "core.sshCommand=x", "push", "-u"]),
            "git push"
        );
        assert_eq!(describe(&["--no-pager", "pull"]), "git pull");
        assert_eq!(describe(&[]), "git");
    }

    /// 一个 origin 指向 ssh 地址的空仓库；传输由测试用 `core.sshCommand` 换成一段 shell。
    /// 那段 shell 经 git 自带的 sh 跑，后面会被 git 接上主机名和远程命令，所以都以 `; :` 收尾吞掉。
    ///
    /// `ssh.variant=ssh` 必须设：认不出名字的 sshCommand，git 会先**静默**跑一遍 `<cmd> -G <host>`
    /// 探测是不是 OpenSSH，再正式跑。测试脚本不看参数，探测那一遍就把整段脚本悄悄跑完了，正式那遍
    /// 的输出晚了整整一段脚本的时长（实测 2026-12-15：16 轮 0.4 秒的脚本，第一行 6.85 秒才到）。
    /// 真实的 `ssh.exe` 按名字就认得，不探测。
    struct Fx {
        dir: tempfile::TempDir,
        repo: String,
    }

    fn fx() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("r");
        std::fs::create_dir(&repo).unwrap();
        let repo = repo.to_str().unwrap().to_string();
        crate::engine::git_cli::run_git(&repo, &["init", "-q"]).unwrap();
        crate::engine::git_cli::run_git(
            &repo,
            &["remote", "add", "origin", "ssh://example.invalid/x.git"],
        )
        .unwrap();
        crate::engine::git_cli::run_git(&repo, &["config", "ssh.variant", "ssh"]).unwrap();
        Fx { dir, repo }
    }

    /// sh 里用的路径：正斜杠，git 自带的 sh 认得 `C:/...`。
    fn sh_path(p: &std::path::Path) -> String {
        p.to_str().unwrap().replace('\\', "/")
    }

    fn ssh(script: &str) -> String {
        format!("core.sshCommand={script}; :")
    }

    /// 只有超时、停不掉的那条路（[`run_git_remote`] 用的），沉默上限换成测试用的短值。
    fn idle_run(path: &str, args: &[&str], idle: Duration) -> Result<String> {
        run_watched(path, args, &[], idle, &AtomicBool::new(false))
    }

    const FETCH: [&str; 3] = ["fetch", "--progress", "origin"];

    fn fetch_with(cfg: &str) -> Vec<&str> {
        let mut args = vec!["-c", cfg];
        args.extend(FETCH);
        args
    }

    #[test]
    fn a_silent_transport_is_ended_after_the_idle_limit() {
        let f = fx();
        let started = Instant::now();
        let cfg = ssh("sleep 60");
        let err = idle_run(&f.repo, &fetch_with(&cfg), Duration::from_millis(1500)).unwrap_err();
        let took = started.elapsed();
        assert_eq!(err.code, "git_timeout", "{}", err.message);
        assert!(err.message.contains("git fetch"), "{}", err.message);
        assert!(err.message.contains("1 秒"), "{}", err.message);
        assert!(
            !err.message.contains("注意："),
            "干净的仓库不该报残留：{}",
            err.message
        );
        assert!(
            took >= Duration::from_millis(1500) && took < Duration::from_secs(15),
            "沉默 1.5 秒就该结束，实际 {took:?}"
        );
    }

    /// 超时结束的是整棵树：git 起的 ssh（这里是 sh 和它起的 sleep）也一起没了。
    /// 只杀 git 或只杀 git 的直接子进程的话，更深一层的进程会在 3 秒后照样写出标记文件。
    /// 非 Windows 只结束 git 本身（已知缺口）。
    ///
    /// `started` 证明孙进程确实起来了：不然 git 还没来得及起 sh 就被结束，测试会空过。
    #[cfg(windows)]
    #[test]
    fn ending_a_command_ends_what_git_started() {
        let f = fx();
        let started = f.dir.path().join("started");
        let mark = f.dir.path().join("mark");
        // 标记由 sh 再起的一个 sh 写：那是 git 的曾孙进程。只由外层 sh 自己写的话，外层一死标记就
        // 写不出来，孙进程逃没逃掉都一样过（tauri dev 实测，2026-12-16：外层 sh 死了，它起的 sleep 还活着）
        let cfg = ssh(&format!(
            "echo x > '{}'; sh -c \"sleep 3; echo x > '{}'\"",
            sh_path(&started),
            sh_path(&mark)
        ));
        let err = idle_run(&f.repo, &fetch_with(&cfg), Duration::from_millis(1500)).unwrap_err();
        assert_eq!(err.code, "git_timeout", "{}", err.message);
        assert!(started.exists(), "sh 没在沉默上限内起来，测试没测到东西");
        std::thread::sleep(Duration::from_secs(4));
        assert!(!mark.exists(), "git 起的进程在超时后还活着，写出了标记");
    }

    #[test]
    fn steady_output_keeps_a_slow_command_alive() {
        // 每轮往 stderr 说一句再睡 0.4 秒，16 轮，总长 6 秒以上，是 2 秒沉默上限的三倍：
        // 只要一直有输出就不该被结束
        let f = fx();
        let cfg = ssh("for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16; do echo tick >&2; sleep 0.4; done; exit 1");
        let idle = Duration::from_secs(2);
        let started = Instant::now();
        let err = idle_run(&f.repo, &fetch_with(&cfg), idle).unwrap_err();
        assert_eq!(err.code, "git_cli", "有输出就不算卡住：{}", err.message);
        assert_eq!(err.message.matches("tick").count(), 16, "{}", err.message);
        assert!(started.elapsed() > idle, "总时长要超过沉默上限才测得到");
    }

    /// 独立 review 第 3 条：git 成功退出、它留下的进程还占着 stdout 时，不能交回空输出。
    /// 用 `!` 别名起一个后台 sleep 占住管道：git 打印完就退出，sleep 还要活 6 秒。
    #[test]
    fn output_survives_a_leftover_process_holding_the_pipe() {
        let f = fx();
        let started = Instant::now();
        let out = run_git_remote(
            &f.repo,
            &["-c", "alias.lingerer=!echo out-line; sleep 6 &", "lingerer"],
        )
        .unwrap();
        assert_eq!(out.trim(), "out-line");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "不该等占着管道的进程结束：{:?}",
            started.elapsed()
        );
    }

    /// 在另一个线程里开一个工具栏操作，跑一条卡住的 fetch，沉默上限 4 秒。
    fn spawn_op(repo: String) -> std::thread::JoinHandle<(Result<String>, Duration)> {
        std::thread::spawn(move || {
            let op = RemoteOp::begin(&repo);
            let cfg = ssh("sleep 60");
            let started = Instant::now();
            let r = run_watched(
                &repo,
                &fetch_with(&cfg),
                &[],
                Duration::from_secs(4),
                &op.flag,
            );
            (r, started.elapsed())
        })
    }

    fn wait_registered(repos: &[&str]) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while repos.iter().any(|r| lock().get(*r).is_none()) {
            assert!(Instant::now() < deadline, "操作没有登记");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn cancel_stops_the_running_operation_of_that_repo_only() {
        let f = fx();
        let other = fx();
        let mine = spawn_op(f.repo.clone());
        let theirs = spawn_op(other.repo.clone());
        wait_registered(&[&f.repo, &other.repo]);
        // 等 git 真的起来再停，测的是「停掉正在跑的进程」
        std::thread::sleep(Duration::from_millis(800));
        // 被结束的 pull 可能留下 index.lock：报错里要点出来（独立 review 第 4 条）
        let git_dir = std::path::Path::new(&f.repo).join(".git");
        std::fs::write(git_dir.join("index.lock"), b"").unwrap();
        assert_eq!(cancel(&f.repo), 1);

        let (r, took) = mine.join().unwrap();
        let err = r.unwrap_err();
        assert_eq!(err.code, "git_cancelled", "{}", err.message);
        assert!(
            took < Duration::from_secs(3),
            "停止要立即生效，实际 {took:?}"
        );
        assert!(err.message.contains("index.lock"), "{}", err.message);
        assert!(git_dir.join("index.lock").exists(), "只报告，不替用户删锁");

        // 另一个仓库的不受影响，照常等到自己的沉默上限
        let (r, took) = theirs.join().unwrap();
        assert_eq!(r.unwrap_err().code, "git_timeout");
        assert!(took >= Duration::from_secs(4));

        assert!(lock().get(&f.repo).is_none(), "结束后要注销");
        assert!(lock().get(&other.repo).is_none());
        assert_eq!(cancel(&f.repo), 0, "没有在进行的操作时停止是 no-op");
    }

    /// 独立 review 第 1 条：命令进来就登记，起 git 之前点的停止不丢；pull 的自动重拉也认同一个标志。
    #[test]
    fn a_stop_before_git_starts_still_counts_for_the_whole_operation() {
        let f = fx();
        let op = RemoteOp::begin(&f.repo);
        assert_eq!(cancel(&f.repo), 1, "操作一开始就能被停");
        let started = Instant::now();
        for _ in 0..2 {
            let err = op.run(&fetch_with(&ssh("sleep 60"))).unwrap_err();
            assert_eq!(err.code, "git_cancelled", "{}", err.message);
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "停过的操作不再起 git"
        );
        drop(op);
        assert!(lock().get(&f.repo).is_none());
    }

    /// 独立 review 第 2 条：护栏的 ls-remote、删远程分支走的 [`run_git_remote`] 不受「停止」影响。
    #[test]
    fn the_stop_button_does_not_reach_plain_remote_commands() {
        let f = fx();
        let repo = f.repo.clone();
        let cfg = ssh("sleep 2; exit 1");
        let run = std::thread::spawn(move || {
            run_git_remote(&repo, &fetch_with(&cfg)).map_err(|e| e.code)
        });
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(cancel(&f.repo), 0, "没有登记，停止找不到它");
        assert_eq!(
            run.join().unwrap().unwrap_err(),
            "git_cli",
            "照常跑完，git 自己失败"
        );
    }

    #[test]
    fn a_normal_failure_is_reported_as_before() {
        let f = fx();
        let err = run_git_remote(&f.repo, &["fetch", "--progress", "no-such-remote"]).unwrap_err();
        assert_eq!(err.code, "git_cli");
        assert!(err.message.contains("no-such-remote"), "{}", err.message);
    }

    #[test]
    fn success_returns_stdout() {
        let f = fx();
        let out = run_git_remote(&f.repo, &["remote"]).unwrap();
        assert_eq!(out.trim(), "origin");
    }
}
