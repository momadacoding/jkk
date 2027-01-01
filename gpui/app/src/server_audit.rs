//! 定时问一次服务器：白名单里有没有代码文件它有、本地没有。用户不知情，所以不能等人来点。

use std::time::{Duration, Instant};

use gpui_kit::*;
use jkk_core::engine::svn_server_set::{audit_server_set_at_baseline, ServerAudit};
use jkk_core::error::GitError;
use jkk_view::svn::audit::{missing, wait, Last};
use jkk_view::svn::sheet::Said;
use jkk_view::svn::Sync;

use crate::svn_state::{inputs, Inputs};
use crate::JkkWindow;

/// 刚打开时让历史、改动先读完。
const SETTLED: Duration = Duration::from_secs(3);

/// 上一次是什么时候问完的、对着什么样子问的。
struct Asked {
    at: Instant,
    of: Option<Inputs>,
    settled: bool,
}

#[derive(Default)]
pub struct Audit {
    found: Option<ServerAudit>,
    last: Option<Asked>,
    running: bool,
    /// 到点再问。换掉它就是重新计时
    later: Option<Task<()>>,
}

type Found = Result<ServerAudit, GitError>;

impl Audit {
    fn take(&mut self, of: Option<Inputs>, found: Found) {
        self.running = false;
        let settled = matches!(
            found,
            Ok(ServerAudit::Matched | ServerAudit::Missing { .. })
        );
        self.last = Some(Asked {
            at: Instant::now(),
            of,
            settled,
        });
        // 没问成不等于没漏：原来的提醒留着
        if let (true, Ok(found)) = (settled, found) {
            self.found = Some(found);
        }
    }
}

impl JkkWindow {
    /// 仓库有过变化，或者切回了窗口：该问就排上。
    pub fn plan_audit(&mut self, cx: &mut Context<Self>) {
        let now = self.svn_state.inputs().cloned();
        let audit = &mut self.svn_state.audit;
        if audit.running {
            return;
        }
        let last = audit.last.as_ref().map(|a| Last {
            age: a.at.elapsed(),
            settled: a.settled,
            same: now.is_some() && a.of == now,
        });
        let after = wait(last).max(SETTLED);
        audit.later = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |this, cx| {
                // 正赶上同步时读不了，下次再读
                if this.svn_state.hooks.is_none() {
                    this.read_hooks(cx);
                }
                this.audit_server(cx);
            });
        }));
    }

    fn audit_server(&mut self, cx: &mut Context<Self>) {
        // 看不见的不问，切回来时会再排；同步途中的样子不能算数，做完会再核对
        if !self.shown || self.svn_state.facts.sync != Sync::Idle || self.doing().is_some() {
            return;
        }
        let Some(repo) = self.repo_path() else { return };
        let opened = self.opened;
        self.svn_state.audit.running = true;
        let work = cx.background_executor().spawn(async move {
            let of = inputs(&repo);
            (of, audit_server_set_at_baseline(&repo))
        });
        cx.spawn(async move |this, cx| {
            let (of, found) = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.opened != opened {
                    return;
                }
                this.svn_state.audit.take(of, found);
                this.plan_audit(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 停在半路时，缺的文件多半是途中的样子，先不说。
    pub fn audit_row(&self) -> Option<Said> {
        let found = self.svn_state.audit.found.as_ref();
        found
            .filter(|_| self.svn_state.facts.sync == Sync::Idle)
            .and_then(missing)
    }
}
