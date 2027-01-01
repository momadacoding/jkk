//! 定时问一次服务器：白名单里有没有代码文件它有、本地没有。用户不知情，所以不能等人来点。

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use gpui_kit::*;
use jkk_core::engine::svn_config::read_config;
use jkk_core::engine::svn_lock;
use jkk_core::engine::svn_server_set::{audit_server_set_at_baseline, ServerAudit};
use jkk_core::engine::svn_sync::SyncVerdict;
use jkk_core::engine::svn_tombstone::{confirm_absent, server_head_rev};
use jkk_core::engine::svn_wc::{enumerate_wcs, server_url_at};
use jkk_core::error::GitError;
use jkk_view::svn::audit::{missing, wait, Last, Lost};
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
    last: Option<Asked>,
    running: bool,
    /// 到点再问。换掉它就是重新计时
    later: Option<Task<()>>,
}

/// 问出来的。没问成时为 None。
type Found = Option<Option<Lost>>;

/// 在后台线程调用。`verdict`：这时本地和基线差在哪。
fn audit(repo: &str, verdict: Option<SyncVerdict>) -> Found {
    let (files, total) = match audit_server_set_at_baseline(repo).ok()? {
        ServerAudit::Matched => return Some(None),
        ServerAudit::NotChecked { .. } => return None,
        ServerAudit::Missing { files, total } => (files, total),
    };
    let mut ask: BTreeSet<String> = files.iter().cloned().collect();
    if let Some(SyncVerdict::ExternallyAdvanced { removed, .. }) = &verdict {
        ask.extend(removed.iter().cloned());
    }
    let exists = at_head(repo, &ask)
        .inspect_err(|e| log::warn!("没问到缺的文件在最新版本上还在不在：{}", e.message))
        .ok();
    Some(Lost::new(files, total, exists, verdict))
}

/// 上面那份清单是按基线那一版列的。跟进问的是最新版本：同事已经删掉的不挡它。
fn at_head(repo: &str, files: &BTreeSet<String>) -> Result<BTreeMap<String, bool>, GitError> {
    let units = {
        let _read = svn_lock::background_read(repo)?;
        enumerate_wcs(repo, &read_config(repo)?.whitelist)?
    };
    let head = server_head_rev(repo, &units)?;
    let urls: Option<Vec<_>> = files
        .iter()
        .map(|f| Some((f.clone(), server_url_at(&units, f, head)?)))
        .collect();
    let urls = urls.ok_or_else(|| GitError::new("svn_outside_units", "有文件不在工作副本里"))?;
    confirm_absent(repo, &urls)
}

impl Audit {
    fn take(&mut self, of: Option<Inputs>, found: &Found) {
        self.running = false;
        let settled = match found {
            Some(lost) => lost.as_ref().is_none_or(Lost::settled),
            None => false,
        };
        self.last = Some(Asked {
            at: Instant::now(),
            of,
            settled,
        });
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
        let status = self.svn_state.facts.status.as_ref();
        let verdict = status.map(|s| s.verdict.clone());
        let work = cx.background_executor().spawn(async move {
            let of = inputs(&repo);
            (of, audit(&repo, verdict))
        });
        cx.spawn(async move |this, cx| {
            let (of, found) = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.opened != opened {
                    return;
                }
                this.svn_state.audit.take(of, &found);
                // 没问成不等于没漏，原来的留着
                if let Some(lost) = found {
                    this.svn_state.facts.lost = lost;
                }
                this.plan_audit(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 停在半路时，缺的文件多半是途中的样子，先不说。
    pub fn audit_row(&self) -> Option<Said> {
        let facts = &self.svn_state.facts;
        (facts.sync == Sync::Idle).then(|| missing(facts)).flatten()
    }
}
