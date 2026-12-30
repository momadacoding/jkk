//! 自动跟进：同一个现场只试一次，没做成说为什么，什么时候再试。
//! 移植自 `src/engine/svnFollow.ts` 的 `autoFollowKey`、`filesChangedRetry`、`heldBackScene`。

use std::collections::HashSet;
use std::time::Duration;

use jkk_core::engine::svn_follow::{AutoConflict, HeldBack};
use jkk_core::engine::svn_sync::{SyncStatus, SyncVerdict};

/// 在哪个现场。HEAD 或 SVN 侧的新内容变了，就是另一个现场。
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub head: Option<String>,
    pub verdict: SyncVerdict,
}

impl Scene {
    /// 没有要跟进的新内容时为 None。
    pub fn of(head: Option<&str>, status: &SyncStatus) -> Option<Self> {
        matches!(status.verdict, SyncVerdict::ExternallyAdvanced { .. }).then(|| Scene {
            head: head.map(str::to_string),
            verdict: status.verdict.clone(),
        })
    }

    /// 剩下的正好是上次有意留下的那几个文件：再试也是一样的结果。
    fn is_only(&self, held: &[HeldBack]) -> bool {
        let SyncVerdict::ExternallyAdvanced {
            changed,
            added,
            removed,
        } = &self.verdict
        else {
            return false;
        };
        let left: HashSet<&str> = changed.iter().map(|c| c.path.as_str()).collect();
        added.is_empty()
            && removed.is_empty()
            && !held.is_empty()
            && left.len() == held.len()
            && held.iter().all(|h| left.contains(h.path.as_str()))
    }
}

/// 没有自动跟进的原因。
#[derive(Debug, Clone, PartialEq)]
pub struct Skip {
    pub message: String,
    pub conflict: Option<AutoConflict>,
}

#[derive(Debug, Default)]
pub struct Auto {
    /// 试过的现场。做完一次会引出新一轮核对，靠它不再试第二遍
    tried: Option<Scene>,
    skip: Option<(Scene, Skip)>,
    /// 上次部分跟进留下的。只管紧接着的那个现场：提交或 SVN 又变了就该再试
    held: Vec<HeldBack>,
    /// 这个现场连着没做成几次
    failures: u32,
    /// 原因可能在外面解除（解决冲突、撤销改动），那不改变现场
    may_clear: bool,
}

const MAX_TRIES: u32 = 3;

impl Auto {
    /// 这个现场要不要试。返回 true 就当作试过了。
    pub fn begin(&mut self, scene: &Scene) -> bool {
        if self.tried.as_ref() == Some(scene) {
            return false;
        }
        if self.skip.as_ref().is_none_or(|(s, _)| s != scene) {
            self.failures = 0;
        }
        self.tried = Some(scene.clone());
        self.may_clear = false;
        let held = std::mem::take(&mut self.held);
        if scene.is_only(&held) {
            let skip = Skip {
                message: held_text(&held),
                conflict: None,
            };
            self.skip = Some((scene.clone(), skip));
            return false;
        }
        true
    }

    pub fn done(&mut self, held: Vec<HeldBack>) {
        *self = Auto {
            held,
            ..Auto::default()
        };
    }

    /// 没做成。返回过多久再试；不用再试时为 None。
    pub fn skipped(
        &mut self,
        code: &str,
        message: &str,
        conflict: Option<AutoConflict>,
    ) -> Option<Duration> {
        let scene = self.tried.clone()?;
        self.failures += 1;
        let again = self.failures < MAX_TRIES;
        let changed = code == "svn_record_files_changed";
        // 别的 git 命令刚好在写，或者准备途中分支动了：等一下就好
        let busy = matches!(
            code,
            "svn_index_busy" | "svn_follow_state_changed" | "sync_in_progress"
        );
        self.may_clear =
            changed || busy || matches!(code, "svn_preflight_conflicted" | "merge_risk");
        let message = match (changed, again) {
            (true, true) => format!("不用处理：{message}\n5 秒后自动再试。"),
            (true, false) => format!(
                "{message}\n已经自动试了 {} 次，文件还在变。写完后点「跟进」。",
                self.failures
            ),
            _ => message.to_string(),
        };
        self.skip = Some((scene, Skip { message, conflict }));
        let wait = if changed { 5 } else { 2 };
        ((changed || busy) && again).then(|| Duration::from_secs(wait))
    }

    /// 等的时间到了，让同一个现场再试一次。
    pub fn retry(&mut self) {
        self.tried = None;
    }

    /// 切回了窗口：原因可能已经在外面解除，再给一次机会。
    pub fn look_again(&mut self) {
        if std::mem::take(&mut self.may_clear) {
            self.tried = None;
            self.failures = 0;
        }
    }

    /// 只认现在这个现场的原因，现场变了旧原因就不作数。
    pub fn skip_for(&self, scene: &Scene) -> Option<&Skip> {
        let (at, skip) = self.skip.as_ref()?;
        (at == scene).then_some(skip)
    }
}

fn held_text(held: &[HeldBack]) -> String {
    let lines: Vec<String> = held
        .iter()
        .take(20)
        .map(|h| format!("{}：{}", h.path, h.reason))
        .collect();
    let more = held.len().saturating_sub(20);
    let more = if more > 0 {
        format!("\n…还有 {more} 个")
    } else {
        String::new()
    };
    format!(
        "上一次自动跟进留下了 {} 个文件，还停在旧基线上，要你来处理：\n{}{more}",
        held.len(),
        lines.join("\n")
    )
}

/// 横幅「详情」里的那一段。
pub(super) fn skip_text(s: &Skip) -> String {
    let Some(c) = &s.conflict else {
        return format!("没有自动跟进：{}", s.message);
    };
    let files: Vec<String> = c
        .files
        .iter()
        .map(|f| {
            if f.svn_removed {
                return format!("{}  SVN 上已删除", f.path);
            }
            let Some(rev) = f.rev else {
                return match f.mine_rev {
                    Some(mine) => format!("{}（你自己在 r{mine} 提交过它）", f.path),
                    None => f.path.clone(),
                };
            };
            let who = f.author.as_deref().map(|a| format!("  {a}"));
            let last = format!("{}  r{rev}{}", f.path, who.unwrap_or_default());
            match f.mine_rev {
                None => last,
                Some(mine) if mine == rev => format!("{last}（你自己的提交）"),
                Some(mine) => format!("{last}（你自己在 r{mine} 也提交过它）"),
            }
        })
        .collect();
    let lag = if c.lagging {
        "\n这些文件不一定在下面的新内容里：当前分支还停在更早的基线上，重放要补上那之后 SVN 上的全部改动。"
    } else {
        ""
    };
    format!(
        "没有自动跟进：当前分支的提交重放到新基线上，有 {} 个文件冲突，要你来判断：\n{}{lag}",
        files.len(),
        super::sheet::listed(&files)
    )
}
