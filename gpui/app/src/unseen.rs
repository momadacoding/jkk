//! 还没切过去看过的标签页：不读整个仓库，只替它们自动 Fetch、看当前分支落后几个。

use std::time::Duration;

use gpui_kit::*;
use jkk_core::engine::auto_fetch::{AutoFetchStatus, Outcome};
use jkk_core::engine::upstream::UpstreamInfo;
use jkk_core::engine::{remote, upstream};

use crate::prefs_file;
use crate::shell::Shell;
use crate::toolbar::{BUSY_RETRY, TICK};

/// 一个没看过的标签页现在知道的。
pub struct Unseen {
    pub upstream: Option<UpstreamInfo>,
    pub fetched: Option<AutoFetchStatus>,
}

/// 在后台线程调用。仓库没了、移动硬盘没插时两样都读不到，标签页就只写路径。
/// `fetch`：先取回再数，数出来的才是新的；`None` 是只看手上有的。
fn look(path: &str, fetch: Option<Option<Duration>>) -> Unseen {
    Unseen {
        fetched: fetch.and_then(|interval| remote::auto_fetch(path, interval).ok()),
        upstream: upstream::read(path).ok(),
    }
}

impl Shell {
    /// 每分钟问一遍，一个问完再问下一个：引擎同一时刻只让一个仓库 Fetch。
    pub fn watch_unseen(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut wait = TICK;
            loop {
                cx.background_executor().timer(wait).await;
                wait = TICK;
                let Ok(paths) = this.update(cx, |this, _| this.unseen_paths()) else {
                    return;
                };
                // 设置目录按线程认（测试里），所以不在后台线程里读
                let interval = prefs_file::auto_fetch_interval();
                // 头一次先都看一眼：前面那个 Fetch 很慢时，后面的也有得显示
                let new = this.update(cx, |this, _| this.unknown(&paths));
                let Ok(new) = new else { return };
                let first = new.into_iter().map(|p| (p, None));
                let then = paths.into_iter().map(|p| (p, Some(interval)));
                for (path, fetch) in first.chain(then) {
                    let repo = path.clone();
                    let work = cx
                        .background_executor()
                        .spawn(async move { look(&repo, fetch) });
                    let found = work.await;
                    let busy = |s: &AutoFetchStatus| s.outcome == Outcome::Busy;
                    if found.fetched.as_ref().is_some_and(busy) {
                        wait = BUSY_RETRY;
                    }
                    let took = this.update(cx, |this, cx| this.took_unseen(path, found, cx));
                    if took.is_err() {
                        return;
                    }
                }
            }
        })
    }
}
