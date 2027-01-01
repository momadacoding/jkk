//! 把监听线程的报告交给界面线程，攒着的合并成一份。
//!
//! 监听的回调在它自己的线程上。界面忙着刷新时可能又来好几次变化，再刷一次就够，
//! 所以这里不排队，只记「有没有变」。

use std::future::poll_fn;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};

use jkk_core::engine::repo_watch::{RepoWatch, WatchEvent};

/// 上次取走之后攒下的事。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Batch {
    pub changed: bool,
    /// 里面有自己改的：不等扫描的间隔
    pub nudged: bool,
    /// 监听出的问题，直接显示给用户
    pub problem: Option<String>,
}

#[derive(Default)]
struct Inbox {
    batch: Batch,
    waker: Option<Waker>,
}

/// 让等着的一方当作有变化，立刻重读。自己刚改过仓库时用，不等监听反应过来。
#[derive(Clone)]
pub struct Nudge(Arc<Mutex<Inbox>>);

impl Nudge {
    pub fn changed(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .batch
            .nudged = true;
        put(&self.0, WatchEvent::Changed);
    }

    /// 当作监听报告的变化。
    #[cfg(test)]
    pub fn watched(&self) {
        put(&self.0, WatchEvent::Changed);
    }
}

/// 一个仓库的变化。丢掉它监听就停；迟到的报告只会落进没人看的收件箱。
pub struct Changes {
    inbox: Arc<Mutex<Inbox>>,
    _watch: Option<RepoWatch>,
}

impl Changes {
    pub fn watch(path: &str) -> Self {
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let to = inbox.clone();
        let watch = RepoWatch::start(path, move |event| put(&to, event));
        Changes {
            inbox,
            _watch: Some(watch),
        }
    }

    pub fn nudge(&self) -> Nudge {
        Nudge(self.inbox.clone())
    }

    /// 等到有事为止，取走攒下的全部。
    pub async fn next(&self) -> Batch {
        poll_fn(|cx| {
            let mut inbox = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
            if inbox.batch == Batch::default() {
                inbox.waker = Some(cx.waker().clone());
                Poll::Pending
            } else {
                Poll::Ready(std::mem::take(&mut inbox.batch))
            }
        })
        .await
    }
}

fn put(inbox: &Mutex<Inbox>, event: WatchEvent) {
    let waker = {
        let mut inbox = inbox.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            WatchEvent::Changed => inbox.batch.changed = true,
            WatchEvent::Error(e) => {
                // 出错时可能丢了事件，顺便补读一次
                inbox.batch.changed = true;
                inbox.batch.problem = Some(format!(
                    "自动刷新可能不完整，看着不对时关掉这个标签页再打开：{e}"
                ));
            }
            WatchEvent::Stopped(e) => {
                inbox.batch.problem = Some(format!(
                    "自动刷新没能启动，之后的变化要关掉这个标签页再打开才看得到：{e}"
                ));
            }
        }
        inbox.waker.take()
    };
    // 放开锁再叫醒：被叫醒的一方马上就要拿这把锁
    if let Some(waker) = waker {
        waker.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Wake};

    #[derive(Default)]
    struct Woken(AtomicUsize);
    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn quiet() -> Changes {
        Changes {
            inbox: Arc::default(),
            _watch: None,
        }
    }

    #[test]
    fn a_waiting_reader_is_woken_and_gets_everything_at_once() {
        let changes = quiet();
        let woken = Arc::new(Woken::default());
        let waker = Waker::from(woken.clone());
        let mut cx = Context::from_waker(&waker);
        let mut next = pin!(changes.next());
        assert!(next.as_mut().poll(&mut cx).is_pending());

        put(&changes.inbox, WatchEvent::Changed);
        put(&changes.inbox, WatchEvent::Changed);
        put(&changes.inbox, WatchEvent::Error("x".into()));
        assert_eq!(woken.0.load(Ordering::SeqCst), 1);
        let Poll::Ready(batch) = next.as_mut().poll(&mut cx) else {
            unreachable!("叫醒之后应当有东西可取");
        };
        assert!(batch.changed);
        assert!(batch.problem.is_some_and(|p| p.ends_with("：x")));

        // 取走就没了，下一次继续等
        assert!(pin!(changes.next()).poll(&mut cx).is_pending());
    }

    #[test]
    fn a_nudge_counts_as_a_change() {
        let changes = quiet();
        changes.nudge().changed();
        let batch = wait(&changes);
        assert!(batch.changed && batch.nudged);
        assert_eq!(batch.problem, None);
        changes.nudge().watched();
        assert!(!wait(&changes).nudged, "监听报告的不算自己改的");
    }

    /// 把 future 跑到底；真的靠 waker 叫醒，不轮询。
    fn wait(changes: &Changes) -> Batch {
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut cx = Context::from_waker(&waker);
        let mut next = pin!(changes.next());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if let Poll::Ready(batch) = next.as_mut().poll(&mut cx) {
                return batch;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "一直没有被叫醒");
            std::thread::park_timeout(left);
        }
    }

    #[test]
    fn a_real_file_change_wakes_the_reader() {
        let dir = temp_dir("changed");
        let changes = Changes::watch(dir.to_str().unwrap_or_default());
        // 目录挂好之前的改动收不到，所以隔一阵写一次，直到收到为止
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = std::thread::spawn({
            let (dir, stop) = (dir.clone(), stop.clone());
            move || {
                let mut n = 0;
                while !stop.load(Ordering::SeqCst) {
                    n += 1;
                    let _ = std::fs::write(dir.join("a.txt"), n.to_string());
                    // 比监听的去抖长，否则一直静不下来
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
        });
        let batch = wait(&changes);
        stop.store(true, Ordering::SeqCst);
        let _ = writer.join();
        drop(changes);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(batch.changed);
        assert_eq!(batch.problem, None);
    }

    #[test]
    fn a_watch_that_cannot_start_says_so_without_asking_for_a_reread() {
        let dir = temp_dir("missing");
        let batch = wait(&Changes::watch(
            dir.join("nope").to_str().unwrap_or_default(),
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!batch.changed);
        assert!(batch.problem.is_some_and(|p| p.contains("没能启动")));
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("jkk-changes-{}-{name}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn what_arrived_while_nobody_was_waiting_is_not_lost() {
        let changes = quiet();
        put(&changes.inbox, WatchEvent::Changed);
        let mut cx = Context::from_waker(Waker::noop());
        let next = pin!(changes.next()).poll(&mut cx);
        assert_eq!(
            next,
            Poll::Ready(Batch {
                changed: true,
                nudged: false,
                problem: None
            })
        );
    }
}
