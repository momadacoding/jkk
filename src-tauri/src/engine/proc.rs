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

/// [`output_watched`] 的结局。三种都带上子进程到结束为止的输出（被结束的那两种是部分输出），
/// 报错时用得上。
#[derive(Debug)]
pub enum Watched {
    /// 自己退出的。退出码由调用方判断
    Exited(std::process::Output),
    /// 连续 `idle` 没有任何输出，整棵进程树已被结束
    IdleTimeout(std::process::Output),
    /// 调用方置了取消标志，整棵进程树已被结束
    Cancelled(std::process::Output),
}

/// 看门狗多久看一次退出、取消和沉默。网络命令一跑就是秒级，多等 25 ms 看不出来。
const WATCH_POLL: std::time::Duration = std::time::Duration::from_millis(25);

/// 进程树被结束之后，等读线程收尾的上限。正常情况下树一死管道就关，几毫秒内读完；
/// 等不到说明还有进程占着管道（Job 没管到的孙进程，或非 Windows），不能把调用方一起卡住。
const READER_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// 同 [`output`]，但带一个看门狗：stdout / stderr **连续 `idle` 没有一个字节**，或者 `cancel`
/// 被置上，就结束整棵进程树（Windows 上连同 git 起的 ssh、git-remote-https、凭据助手）。
///
/// 只看「有没有输出」不看总时长：大仓库的 fetch 可以跑很久，只要还在报进度就不该被打断。
/// 调用方要让命令在干活时有输出（git 的网络命令加 `--progress`，stderr 不是终端时它默认不报）。
///
/// stdin 为空（与 `output()` 相同），会覆盖调用方在 `cmd` 上设过的 stdio。
///
/// # 被结束之后
///
/// 已经做完的事不会撤销：push 可能已经到了远程，pull 可能已经取回、还没合并。返回值只说明
/// 「是我们结束的」，仓库停在什么状态要调用方的报错提醒用户去看。
#[track_caller]
pub fn output_watched(
    cmd: &mut Command,
    idle: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> std::io::Result<Watched> {
    use std::process::Stdio;
    use std::sync::atomic::Ordering;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let timer = perf::ProcTimer::start(cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            if let Some(timer) = timer {
                timer.finish(Err(&e));
            }
            return Err(e);
        }
    };
    let tree = ProcessTree::adopt(&child);
    let start = std::time::Instant::now();
    // 最后一次读到字节的时刻，按距 start 的毫秒数存，两条读线程都写
    let last = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let stdout = child.stdout.take().map(|s| drain(s, start, last.clone()));
    let stderr = child.stderr.take().map(|s| drain(s, start, last.clone()));

    enum End {
        Exited,
        Idle,
        Cancelled,
    }
    let waited = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok((status, End::Exited)),
            Ok(None) => {}
            Err(e) => break Err(e),
        }
        let end = if cancel.load(Ordering::Relaxed) {
            Some(End::Cancelled)
        } else {
            // 读线程可能在两次取值之间刚写过，last 比这里的 elapsed 还新：减出负数就是「刚有输出」
            let quiet =
                (start.elapsed().as_millis() as u64).saturating_sub(last.load(Ordering::Relaxed));
            (quiet >= idle.as_millis() as u64).then_some(End::Idle)
        };
        if let Some(end) = end {
            tree.terminate();
            // Job 没建起来时 terminate 什么也没做，至少把 git 自己结束掉
            let _ = child.kill();
            break child.wait().map(|status| (status, end));
        }
        std::thread::sleep(WATCH_POLL);
    };
    if let Some(timer) = timer {
        timer.finish(waited.as_ref().map(|(s, _)| s));
    }
    let (status, end) = match waited {
        Ok(w) => w,
        Err(e) => {
            tree.terminate();
            let _ = child.kill();
            return Err(e);
        }
    };
    // git 自己退出之后，还占着管道的只可能是它留下的孙进程。只等 READER_GRACE，不去结束它们：
    // 正常跑完的路上不杀任何东西。等不到 EOF 也交出**已经读到的全部**：git 已经退出，它写的
    // 都在管道里、读线程早读走了，缺的只是那个孙进程以后可能再写的东西（独立 review 第 3 条：
    // 原来等不到就交空输出，ls-remote 成功却拿到空 stdout，会被当成「远程上没有这条分支」）
    let collect = |r: Option<Reader>| r.map(Reader::finish).unwrap_or_default();
    let out = std::process::Output {
        status,
        stdout: collect(stdout),
        stderr: collect(stderr),
    };
    Ok(match end {
        End::Exited => Watched::Exited(out),
        End::Idle => Watched::IdleTimeout(out),
        End::Cancelled => Watched::Cancelled(out),
    })
}

/// 一条管道的读线程：边读边追加到共享的缓冲里，读到 EOF 时发 `done`。
struct Reader {
    buf: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    done: std::sync::mpsc::Receiver<()>,
}

impl Reader {
    /// 等读线程读到 EOF，最多 [`READER_GRACE`]；然后交出已经读到的全部（等到了就是完整的）。
    fn finish(self) -> Vec<u8> {
        if self.done.recv_timeout(READER_GRACE).is_err() {
            log::debug!("还有进程占着 git 的输出管道，只交出已经读到的部分");
        }
        let mut buf = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *buf)
    }
}

/// 在单独的线程里把一条管道读到 EOF，每读到字节就追加进缓冲、刷新 `last`。
/// 调用方不等它时线程在管道关掉时自己结束。
fn drain(
    mut pipe: impl std::io::Read + Send + 'static,
    start: std::time::Instant,
    last: std::sync::Arc<std::sync::atomic::AtomicU64>,
) -> Reader {
    let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (tx, done) = std::sync::mpsc::channel();
    let sink = buf.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    sink.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .extend_from_slice(&chunk[..n]);
                    last.store(
                        start.elapsed().as_millis() as u64,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                }
            }
        }
        let _ = tx.send(());
    });
    Reader { buf, done }
}

#[cfg(windows)]
/// PE 头里 Subsystem 字段的「控制台程序」（`IMAGE_SUBSYSTEM_WINDOWS_CUI`）。图形程序是 2。
const SUBSYSTEM_CONSOLE: u16 = 3;

/// exe 文件的开头 4 KB，PE 头都在里面；读不出为 `None`。
#[cfg(windows)]
fn read_head(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(4096)
        .read_to_end(&mut head)
        .ok()?;
    Some(head)
}

/// 从一个 exe 文件的开头字节里读出 PE 的 Subsystem 字段；不是 PE 文件为 `None`。
///
/// DOS 头 0x3C 处是 PE 头的偏移；PE 头是 4 字节签名 + 20 字节 COFF 头，之后是可选头，
/// Subsystem 在可选头第 68 字节，PE32 与 PE32+ 相同。
#[cfg(windows)]
fn pe_subsystem(bytes: &[u8]) -> Option<u16> {
    let at = |i: usize, n: usize| bytes.get(i..i + n);
    if at(0, 2)? != b"MZ" {
        return None;
    }
    let pe = u32::from_le_bytes(at(0x3C, 4)?.try_into().ok()?) as usize;
    if at(pe, 4)? != b"PE\0\0" {
        return None;
    }
    let sub = at(pe + 24 + 68, 2)?;
    Some(u16::from_le_bytes([sub[0], sub[1]]))
}

/// 一个子进程连同它之后起的所有子孙进程，能一次结束掉。
///
/// Windows：放进一个**单独的** Job，`terminate` 时结束其中的控制台程序（见 `tree_job::Job::terminate`
/// 为什么不用 `TerminateJobObject`）。不设 kill-on-close：
/// 正常跑完时 git 可能留下有意脱离的后台进程（`gc --auto --detach`），关句柄不能把它们一起杀了。
/// 与 [`end_with_app`] 的全局 Job 是两回事：那个管「jkk 退出时」，这个管「这一条超时 / 取消时」。
///
/// 非 Windows：只结束子进程本身（已知缺口，同 [`end_with_app`]）。
struct ProcessTree {
    #[cfg(windows)]
    job: Option<tree_job::Job>,
}

impl ProcessTree {
    #[cfg(windows)]
    fn adopt(child: &std::process::Child) -> Self {
        Self {
            job: tree_job::Job::adopt(child),
        }
    }

    #[cfg(not(windows))]
    fn adopt(_child: &std::process::Child) -> Self {
        Self {}
    }

    /// 结束整棵树。重复调用无害。
    fn terminate(&self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)] // Job Object 只有 Win32 C API，没有安全封装
mod tree_job {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList,
        QueryInformationJobObject, JOBOBJECT_BASIC_PROCESS_ID_LIST,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    /// 被 Job 结束的进程的退出码。随便取一个非 0，调用方不看它（看的是 [`super::Watched`]）。
    const TERMINATED: u32 = 1;

    pub struct Job(HANDLE);

    // HANDLE 里是裸指针；Job 句柄本身可以跨线程使用
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Job {
        /// 建 Job 并把子进程放进去。任何一步不成都是 `None`（只记日志）：调用方退回只结束 git 本身。
        ///
        /// 起进程到放进 Job 之间子进程已经起的孙进程不在 Job 里，窗口是微秒级的，理由同
        /// `app_job`（拿不到主线程句柄，没法 CREATE_SUSPENDED）。
        ///
        /// **不设 `BREAKAWAY_OK`**（与 `app_job` 不同）。设了的话，git 起的 MSYS 程序（`sh`、Git for
        /// Windows 的 `ssh`）再起子进程时带 `CREATE_BREAKAWAY_FROM_JOB`，那些进程就脱离了 Job，
        /// 结束整棵树时漏掉（tauri dev 实测，2026-12-16：`sh` 结束了，它起的 `sleep` 还活着、占着
        /// stderr 管道）。不设时 MSYS 看到 Job 不许脱离就不带这个标志，子孙都留在 Job 里（同日实测）。
        pub fn adopt(child: &std::process::Child) -> Option<Self> {
            let job = match unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) } {
                Ok(h) => Self(h),
                Err(e) => {
                    log::warn!("建不起进程树的 Job，超时时只能结束 git 本身：{e}");
                    return None;
                }
            };
            // 新建的 Job 不带任何限制，正是要的：不许脱离、不在关句柄时结束（见 `ProcessTree`）
            let process = HANDLE(child.as_raw_handle());
            if let Err(e) = unsafe { AssignProcessToJobObject(job.0, process) } {
                log::warn!(
                    "子进程 {} 没放进进程树的 Job，超时时只能结束 git 本身：{e}",
                    child.id()
                );
                return None;
            }
            Some(job)
        }

        /// 结束 Job 里的**控制台程序**：git、ssh、sh、git-remote-https、凭据助手的命令行部分。
        /// 图形程序留着（独立 review 第 5 条）：GCM 用浏览器登录时，浏览器如果原本没开，新起的浏览器
        /// 进程就是 GCM 的子进程、也在这个 Job 里；`TerminateJobObject` 会把用户整个浏览器连同所有
        /// 标签页一起关掉。认不出类型的也留着：宁可漏掉一个，也不误杀用户的程序。
        ///
        /// 一轮里刚被结束的进程可能已经起了新的子进程，所以多扫几轮，直到没有可结束的为止。
        pub fn terminate(&self) {
            for _ in 0..5 {
                let mut ended = 0;
                for pid in self.pids() {
                    if end_if_console(pid) {
                        ended += 1;
                    }
                }
                if ended == 0 {
                    break;
                }
            }
        }

        /// Job 里现有进程的 pid。查不到时为空。
        fn pids(&self) -> Vec<u32> {
            const MAX: usize = 1024;
            // 表头两个 u32，后面是 pid 数组；按 usize 对齐分配，表头占的格数从字段偏移算
            let head = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList)
                / std::mem::size_of::<usize>();
            let mut buf = vec![0usize; head + MAX];
            let bytes = std::mem::size_of_val(buf.as_slice()) as u32;
            let ok = unsafe {
                QueryInformationJobObject(
                    Some(self.0),
                    JobObjectBasicProcessIdList,
                    buf.as_mut_ptr().cast(),
                    bytes,
                    None,
                )
            };
            if let Err(e) = ok {
                log::warn!("列不出进程树 Job 里的进程：{e}");
                return Vec::new();
            }
            let list = unsafe { &*(buf.as_ptr() as *const JOBOBJECT_BASIC_PROCESS_ID_LIST) };
            let n = (list.NumberOfProcessIdsInList as usize).min(MAX);
            buf[head..head + n].iter().map(|&p| p as u32).collect()
        }
    }

    /// 是控制台程序就结束它，返回结束了没有。打不开、读不出映像、不是控制台程序都不动。
    fn end_if_console(pid: u32) -> bool {
        let Ok(handle) = (unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                false,
                pid,
            )
        }) else {
            return false;
        };
        let mut name = [0u16; 1024];
        let mut len = name.len() as u32;
        let image = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(name.as_mut_ptr()),
                &mut len,
            )
        }
        .ok()
        .map(|_| std::path::PathBuf::from(String::from_utf16_lossy(&name[..len as usize])));
        let console = image
            .and_then(|p| super::read_head(&p))
            .is_some_and(|bytes| super::pe_subsystem(&bytes) == Some(super::SUBSYSTEM_CONSOLE));
        let ended = console && unsafe { TerminateProcess(handle, TERMINATED) }.is_ok();
        let _ = unsafe { CloseHandle(handle) };
        ended
    }

    impl Drop for Job {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// 结束进程树时只结束控制台程序、放过浏览器这类图形程序（独立 review 第 5 条），
    /// 靠的就是这个判断：认错了要么漏杀 git，要么误杀用户的浏览器。
    #[test]
    fn pe_subsystem_tells_console_from_gui() {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let read = |p: std::path::PathBuf| read_head(&p).unwrap_or_else(|| panic!("读不出 {p:?}"));
        let sys = std::path::Path::new(&windir).join("System32");
        assert_eq!(
            pe_subsystem(&read(sys.join("cmd.exe"))),
            Some(SUBSYSTEM_CONSOLE)
        );
        assert_eq!(
            pe_subsystem(&read(sys.join("notepad.exe"))),
            Some(2),
            "图形程序"
        );
        assert_eq!(
            pe_subsystem(&read(std::env::current_exe().unwrap())),
            Some(SUBSYSTEM_CONSOLE)
        );
        assert_eq!(pe_subsystem(b"not a pe"), None);
        assert_eq!(pe_subsystem(b""), None);
        let mut fake = b"MZ".to_vec();
        fake.resize(0x40, 0);
        fake[0x3C] = 0xF0; // PE 头偏移指到文件外
        assert_eq!(pe_subsystem(&fake), None, "截断的头不能越界");
    }
}
