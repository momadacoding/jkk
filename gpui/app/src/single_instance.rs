//! 一台机器上只开一个：再启动时把参数交给开着的那个，自己退出。会话、设置、全局快捷键都按一个进程设计。
//!
//! 靠一条命名管道：第一个建得出来，后面的建不出来，就去连它。开发版不用：几个 worktree 同时开着时，
//! 后起的会唤起先起的那个，看到的不是自己的代码。

/// 第二个实例交过来的。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Handover {
    pub repo: Option<String>,
    pub perf: bool,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Handover {
    fn encode(&self) -> String {
        let perf = if self.perf { "perf" } else { "" };
        format!("{perf}\n{}", self.repo.as_deref().unwrap_or_default())
    }

    /// 什么都没写就断开也算一次：至少把窗口拿出来。
    fn decode(text: &str) -> Self {
        let (perf, repo) = text.split_once('\n').unwrap_or_default();
        Handover {
            repo: (!repo.is_empty()).then(|| repo.to_string()),
            perf: perf == "perf",
        }
    }
}

#[cfg(windows)]
pub use windows_pipe::{claim, name, Claim};

#[cfg(windows)]
#[allow(unsafe_code)] // 命名管道的服务端只有 Win32 接口
mod windows_pipe {
    use std::fs::{File, OpenOptions};
    use std::io::{Read as _, Write as _};
    use std::os::windows::io::{FromRawHandle as _, IntoRawHandle as _};
    use std::time::{Duration, Instant};

    use windows::core::HSTRING;
    use windows::Win32::Foundation::{
        GetLastError, ERROR_ACCESS_DENIED, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        HANDLE, WIN32_ERROR,
    };
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

    use super::Handover;

    /// 路径再长也用不到这么多。
    const MAX: u64 = 64 * 1024;
    const PATIENCE: Duration = Duration::from_secs(3);

    pub enum Claim {
        /// 就是第一个，往后有人来就听得到。
        First(Pipe),
        /// 已经交给开着的那个了。
        HandedOver,
        /// 有一个开着，但交不过去。
        Stuck(std::io::Error),
        /// 管道建不了，不知道有没有别人。照常启动，好过打不开。
        Alone,
    }

    pub struct Pipe(File);

    /// 每个登录会话各开各的：同一台机器上两个人都登录着时，不该唤起别人的窗口。
    pub fn name(app: &str) -> String {
        let mut session = 0;
        // SAFETY: 只往这个局部变量里写；读不出来就都算 0 号
        let _ = unsafe { ProcessIdToSessionId(std::process::id(), &mut session) };
        format!(r"\\.\pipe\{app}.gpui.{session}")
    }

    pub fn claim(name: &str, handover: &Handover) -> Claim {
        let start = Instant::now();
        loop {
            match create(name) {
                Ok(pipe) => return Claim::First(pipe),
                // 已经有一条了
                Err(e) if e == ERROR_ACCESS_DENIED || e == ERROR_PIPE_BUSY => {}
                Err(_) => return Claim::Alone,
            }
            match send(name, handover) {
                Ok(()) => return Claim::HandedOver,
                Err(e) if start.elapsed() > PATIENCE => return Claim::Stuck(e),
                // 另一个刚起的正在交，等一等；或者开着的那个刚好退出了，那就轮到自己
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    fn create(name: &str) -> Result<Pipe, WIN32_ERROR> {
        // SAFETY: 名字以 NUL 结尾（HSTRING），活到调用返回；没有传安全描述符。
        // 出错码要紧接着取，中间不能有别的系统调用
        let (pipe, error) = unsafe {
            let pipe = CreateNamedPipeW(
                &HSTRING::from(name),
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                0,
                4096,
                0,
                None,
            );
            (pipe, GetLastError())
        };
        if pipe.is_invalid() {
            return Err(error);
        }
        // SAFETY: 刚建出来的句柄，只交给这一个 File 管
        Ok(Pipe(unsafe { File::from_raw_handle(pipe.0) }))
    }

    fn send(name: &str, handover: &Handover) -> std::io::Result<()> {
        // 不放行的话，开着的那个抢不到前台，只会在任务栏上闪。
        // SAFETY: 没有指针参数；放行不了也照样往下走
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        let mut pipe = OpenOptions::new().write(true).open(name)?;
        pipe.write_all(handover.encode().as_bytes())
    }

    impl Pipe {
        /// 在后台线程里一直听，直到进程退出。
        pub fn listen(self, mut heard: impl FnMut(Handover) + Send + 'static) {
            let raw = self.0.into_raw_handle() as usize;
            std::thread::spawn(move || {
                let handle = HANDLE(raw as *mut _);
                // SAFETY: 句柄归这个线程，到进程退出都不关
                let mut pipe =
                    std::mem::ManuallyDrop::new(unsafe { File::from_raw_handle(handle.0) });
                loop {
                    // SAFETY: 句柄有效；没有用重叠 IO
                    let connected = match unsafe { ConnectNamedPipe(handle, None) } {
                        Ok(()) => true,
                        // 在调用之前就连上了，也算；写完又断开了的，写的东西还读得到
                        Err(e) => [ERROR_PIPE_CONNECTED, ERROR_NO_DATA]
                            .iter()
                            .any(|early| e.code() == early.to_hresult()),
                    };
                    if connected {
                        let mut text = Vec::new();
                        // 对方写完就断开，读到断开为止
                        let _ = (&mut *pipe).take(MAX).read_to_end(&mut text);
                        heard(Handover::decode(&String::from_utf8_lossy(&text)));
                    } else {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    // SAFETY: 句柄有效
                    let _ = unsafe { DisconnectNamedPipe(handle) };
                }
            });
        }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod tests {
        use super::{claim, name, Claim, Handover};
        use std::sync::mpsc;
        use std::time::Duration;

        #[test]
        fn later_starts_are_handed_to_the_first_one() {
            let name = name(&format!("jkk-test-{}", std::process::id()));
            let Claim::First(pipe) = claim(&name, &Handover::default()) else {
                unreachable!("名字里带着进程号，不会有别人");
            };
            let (tx, rx) = mpsc::channel();
            pipe.listen(move |h| tx.send(h).unwrap());
            for repo in [Some("C:/工程/jkk"), None, Some("D:/b")] {
                let sent = Handover {
                    repo: repo.map(String::from),
                    perf: repo.is_none(),
                };
                assert!(matches!(claim(&name, &sent), Claim::HandedOver));
                assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), sent);
            }
        }

        #[test]
        fn one_that_came_before_anyone_listened_is_still_heard() {
            let name = name(&format!("jkk-early-{}", std::process::id()));
            let Claim::First(pipe) = claim(&name, &Handover::default()) else {
                unreachable!("名字里带着进程号，不会有别人");
            };
            let sent = Handover {
                repo: Some("C:/工程/jkk".into()),
                perf: false,
            };
            assert!(matches!(claim(&name, &sent), Claim::HandedOver));
            let (tx, rx) = mpsc::channel();
            pipe.listen(move |h| tx.send(h).unwrap());
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), sent);
        }

        #[test]
        fn a_new_start_is_the_first_again_after_the_old_one_is_gone() {
            let name = name(&format!("jkk-gone-{}", std::process::id()));
            for _ in 0..2 {
                let first = claim(&name, &Handover::default());
                assert!(matches!(first, Claim::First(_)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Handover;

    #[test]
    fn a_handover_survives_the_trip() {
        for repo in [None, Some("C:/a b/工程".to_string())] {
            for perf in [false, true] {
                let sent = Handover {
                    repo: repo.clone(),
                    perf,
                };
                assert_eq!(Handover::decode(&sent.encode()), sent);
            }
        }
        assert_eq!(Handover::decode(""), Handover::default());
    }
}
