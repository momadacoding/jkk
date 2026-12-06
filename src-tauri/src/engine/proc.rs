//! 启动子进程的唯一入口。

use crate::engine::perf;
use std::ffi::OsStr;
use std::process::Command;

/// Windows `CreateProcess` 的 `CREATE_NO_WINDOW`（`processthreadsapi.h`）。
///
/// 直接写字面量而不是用 `windows` crate 的常量：那个常量在
/// `Win32_System_Threading` feature 下，为一个 `u32` 打开整个 feature 不划算。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 构造一个不会闪出 console 黑框的 `Command`。
///
/// release 构建带 `windows_subsystem = "windows"`（见 `src/main.rs`），GUI 进程
/// 自己没有 console。Windows 在这种父进程下启动 console 子进程时会**新分配一个
/// console 窗口**，而 git.exe 正是 console 程序——于是 pull、删分支、commit 等
/// 每个操作都闪一下黑框。`CREATE_NO_WINDOW` 就是让系统别分配这个窗口。
///
/// debug 构建是 console 子系统、有 console 可继承，所以 `pnpm tauri dev` 里
/// 看不到这个缺陷，只有装机版才暴露——不要用 dev 窗口来验证它。
///
/// 该标志只影响 console 分配：对 GUI 程序（explorer.exe、VS Code）被系统忽略，
/// 也不影响 stdin/stdout/stderr 的管道重定向，因此 `output()` 照常拿得到 stdout。
#[cfg(windows)]
pub fn hidden_command<S: AsRef<OsStr>>(program: S) -> Command {
    use std::os::windows::process::CommandExt;
    let mut cmd = Command::new(program);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// 非 Windows 平台不存在「给子进程分配 console 窗口」这回事，直通即可。
#[cfg(not(windows))]
pub fn hidden_command<S: AsRef<OsStr>>(program: S) -> Command {
    Command::new(program)
}

/// `cmd.output()`，记录模式（`--perf`）开着时顺便记一条 `proc`。
///
/// git / svn / gh 的 `output()` 一律走这里，记录才覆盖得全；关闭时只多一次
/// `OnceLock::get`，起进程的方式与直接 `output()` 完全相同。
#[track_caller]
pub fn output(cmd: &mut Command) -> std::io::Result<std::process::Output> {
    let timer = perf::ProcTimer::start(cmd);
    let out = cmd.output();
    if let Some(timer) = timer {
        timer.finish(out.as_ref().map(|o| &o.status));
    }
    out
}

/// 同 [`output`]，但子进程随 jkk 一起结束：起来之后立刻放进 [`end_with_app`] 的 Job。
///
/// 只给**只读**命令用（调用方负责判断）。stdio 与 `output()` 的默认相同：stdin 为空、
/// stdout / stderr 用管道收——`output()` 内部就是这样设的，这里显式写出来，因为要先
/// `spawn` 拿到进程句柄才能放进 Job。会覆盖调用方在 `cmd` 上设过的 stdio。
#[track_caller]
pub fn output_ending_with_app(cmd: &mut Command) -> std::io::Result<std::process::Output> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let timer = perf::ProcTimer::start(cmd);
    let out = cmd.spawn().and_then(|child| {
        end_with_app(&child);
        child.wait_with_output()
    });
    if let Some(timer) = timer {
        timer.finish(out.as_ref().map(|o| &o.status));
    }
    out
}

/// 把刚起的子进程放进一个 kill-on-close 的 Job：jkk 退出时（含崩溃、被强杀，系统都会关掉
/// 进程的句柄）Job 里的进程一起被结束（GitHub 第 205 条：父进程退出后 `svn ls -R` 还跑了
/// 一个小时）。
///
/// # 只给只读命令用
///
/// 托盘「退出」直接 `app.exit(0)`，不等正在跑的操作；MSI 升级时 Restart Manager 也会让 jkk
/// 退出。`svn update` / `git commit` 被半路结束会把工作副本锁住、留下 `index.lock`，比留一个
/// 孤儿进程糟得多，所以写操作不进 Job，照旧跑完。
///
/// # 管不到的
///
/// - 起进程到放进 Job 之间，子进程已经起了的孙进程（svn+ssh 的 ssh）不在 Job 里。std 拿不到
///   主线程句柄，没法 `CREATE_SUSPENDED` 再恢复；`PROC_THREAD_ATTRIBUTE_JOB_LIST` 要用不稳定的
///   `raw_attribute`。这个窗口是微秒级的
/// - Job 建不起来、放不进去时只记日志、不报错：子进程照常跑，只是退回原来「不跟着结束」的行为
pub fn end_with_app(child: &std::process::Child) {
    #[cfg(windows)]
    app_job::assign(child);
    #[cfg(not(windows))]
    let _ = child;
}

/// 非 Windows 平台不做：没有对应的 Job，留作已知缺口（同第 80 条非 Windows 的那一组）。
#[cfg(windows)]
#[allow(unsafe_code)] // Job Object 只有 Win32 C API，没有安全封装
mod app_job {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    /// 全进程一个 Job，句柄存成整数（`HANDLE` 里是裸指针，不能直接放进 static）。
    /// 故意不关：它要活到进程结束，由系统关掉时触发 kill-on-close。`None` = 建不起来。
    static JOB: OnceLock<Option<usize>> = OnceLock::new();

    fn job() -> Option<HANDLE> {
        let raw = *JOB.get_or_init(|| match create() {
            Ok(h) => Some(h.0 as usize),
            Err(e) => {
                log::warn!("建不起子进程的 Job，jkk 退出时只读的 svn 不会跟着结束：{e}");
                None
            }
        });
        raw.map(|r| HANDLE(r as *mut core::ffi::c_void))
    }

    fn create() -> windows::core::Result<HANDLE> {
        let job = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // BREAKAWAY_OK：子进程自己带 CREATE_BREAKAWAY_FROM_JOB 起孙进程时放行，不让那次
        // CreateProcess 以「拒绝访问」失败。这类孙进程是明确要求脱离的，本来就不该跟着结束
        info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        let set = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if let Err(e) = set {
            // 没设上 kill-on-close 的 Job 放进去也没用，关掉、当作建不起来
            let _ = unsafe { CloseHandle(job) };
            return Err(e);
        }
        Ok(job)
    }

    pub fn assign(child: &std::process::Child) {
        let Some(job) = job() else { return };
        let process = HANDLE(child.as_raw_handle());
        if let Err(e) = unsafe { AssignProcessToJobObject(job, process) } {
            // 进程已经退出时也会失败，那是正常的；但 jkk 自己被放在不许嵌套的 Job 里时，每一条
            // 都会失败、修复整个失效（独立 review 第 6 条）。第一次记 warn 让日志里看得见，之后只记 debug
            if FIRST_FAILURE.swap(false, std::sync::atomic::Ordering::Relaxed) {
                log::warn!(
                    "子进程 {} 没放进 Job（若它已经退出则无妨；若之后每条都失败，jkk 退出时只读的 svn 不会跟着结束）：{e}",
                    child.id()
                );
            } else {
                log::debug!("子进程 {} 没放进 Job：{e}", child.id());
            }
        }
    }

    static FIRST_FAILURE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
}
