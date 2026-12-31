//! 初始化向导的编排与失败回退（spec §6.5），以及重建基线 R1–R5（spec §16）。
//!
//! 两者放同一个文件，是因为它们共用同一段录制序列（临时索引 → `write-tree` →
//! `commit-tree` → 体检 → `update-ref`）。拆开会让这段最不能写错的代码被抄两遍。
//!
//! # 回退是这里的核心，不是收尾
//!
//! 初始化会在用户的 SVN 工作副本里**创建 `.git`**。任何一步失败都必须把它删干净，
//! 否则用户下次打开这个目录时会看到一个半成品混合仓库——而 §6.1 的识别会把它判成
//! `SvnSuspicious` 并阻断，用户完全不知道发生了什么。

use crate::engine::git_cli::{run_git, run_git_code};
use crate::engine::svn_attributes::{has_eol_rule, restore_attributes, write_attributes};
use crate::engine::svn_base_blobs::{BaseBlobs, Saving};
use crate::engine::svn_baseline::{
    git_dir, hash_blob, hash_blob_dry, publish_baseline, refresh_index_stat, swap_index_to_tree,
    IndexEdit, TempIndex,
};
use crate::engine::svn_basemap::{read_base_map, BaseMap};
use crate::engine::svn_cli::{run_svn, RunAhead};
use crate::engine::svn_config::{
    normalize_whitelist_entry, write_config, DisabledGitignore, SvnConfig, BASELINE_BRANCH,
    RESPECT_GITIGNORE_VERSION, SVN_GIT_MODE,
};
use crate::engine::svn_dirty::{
    classify, explained_paths, read_dirty, replaced_without_history,
    replaced_without_history_paths, Fix,
};
use crate::engine::svn_exclude::{generate_exclude, write_exclude};
use crate::engine::svn_externals::{detect_pinned, PinnedExternal};
use crate::engine::svn_gitignore::{
    detect_conflicts, detect_with_renames, disable_gitignore, display_path, restore_gitignores,
    scan_tree, GitCtx, GitignoreConflict, ProbeGitDir, RuleEffect, MAX_RENAME_ROUNDS,
};
use crate::engine::svn_health::{
    check_baseline_map, check_baseline_map_with_nodes, prefetch_excluded_nodes,
    prefetch_floor_diffs, ExcludedAhead, ExplainedOrigin, Health, HealthMap,
};
use crate::engine::svn_include_check::{dry_run_include_set, verify_include_set_listing};
use crate::engine::svn_nested::NestedGit;
use crate::engine::svn_nodes::{compute_map, read_node_status, NodeStatus};
use crate::engine::svn_preflight::{check_targets, run_preflight_with, Preflight};
use crate::engine::svn_pristine::{cat_base, BaseContent};
use crate::engine::svn_scope::WScope;
use crate::engine::svn_sync::{tree_files, BaseMapSummary};
use crate::engine::svn_tombstone::read_denied;
use crate::engine::svn_wc::enumerate_wcs;
use crate::engine::svn_xml::{parse_info, StatusEntry};
use crate::error::{GitError, Result};
use crate::vcs::{detect_repo_kind, RepoKind};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

/// 初始化完成后立刻切上去的工作分支。UI 禁止在基线分支上开发提交（spec §6.4）。
const WORK_BRANCH: &str = "work";

pub struct InitRequest {
    pub repo_root: String,
    pub whitelist: Vec<String>,
    pub extensions: Vec<String>,
}

/// 用户在向导第 3 步对起作用的 `.gitignore` 做的选择（2026-10-28 设计 §3）。
///
/// 缺省 = 不尊重、一个都没看过：只要查到起作用的 `.gitignore` 就拦下送回第 3 步，
/// 不会在用户没看过的情况下改任何文件。
#[derive(Debug, Clone, Default)]
pub struct GitignoreChoice {
    /// 勾了「尊重已有的 .gitignore 规则」。
    pub respect: bool,
    /// 第 3 步展示过的 `.gitignore`（[`GitignoreConflict::path`]）。
    pub acknowledged: Vec<String>,
}

/// 建库对 `.gitignore` 做了什么，完成页据此说明（设计 §3「完成页」）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitignoreOutcome {
    /// 按「尊重」口径建的库。
    pub respected: bool,
    /// 建库时查到的起作用的 `.gitignore`。
    pub conflicts: Vec<GitignoreConflict>,
    /// 被改名停用的（不尊重时）。
    pub disabled: Vec<RenamedGitignore>,
}

/// 一次改名停用，**完整的 Windows 形态路径**，给完成页显示。配置里记的是相对路径。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenamedGitignore {
    pub from: String,
    pub to: String,
}

/// 初始化的结果。**`health` 与 `pinned` 都不是失败**，是要在 UI 上如实显示的状态。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitReport {
    /// 首个基线记账的 floor：单值时就是那个 N，混合版本时是最旧的文件 revision
    /// （计划 Task 5，分析 §6.1）。
    pub node_rev: u64,
    /// 首个基线 commit 的 OID。
    pub baseline: String,
    /// 体检结果。`NotChecked` **不阻断**，但必须显示成「基线未经体检」
    /// （spec §6.8.6 第三行）。
    pub health: Health,
    /// P5 命中的被钉死 external。非空即进入 pinned 模式（spec §6.5.3），
    /// 同样不阻断。
    pub pinned: Vec<PinnedExternal>,
    /// 各阶段耗时，按执行顺序。失败时同样的内容附在错误正文末尾。
    pub timings: Vec<PhaseTiming>,
    /// 对起作用的 `.gitignore` 做了什么。
    pub gitignore: GitignoreOutcome,
}

/// 一个阶段花了多久。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseTiming {
    pub phase: String,
    pub millis: u64,
}

/// 建库各阶段的计时器。
///
/// # 为什么耗时要进 UI，而不只是写日志
///
/// Rust 日志插件只在 debug 构建启用（`lib.rs`），装机版里 `log::info!` 不落地。
/// 2026-10-27 用户在自己机器的安装版上反馈「确认并建库」要半小时，却没法知道花在哪一步。
/// 所以成功时进 [`InitReport::timings`]，失败时由 [`PhaseClock::annotate`] 附在
/// 错误正文末尾；`log::info!` 只是开发时顺带看的。
///
/// 录制服务器树的那几步是共用的（同步、重建也走），所以计时器带一个 `scope`
/// 写进日志，免得同步时日志里冒出「建库阶段」误导排查（第二轮 review）。
struct PhaseClock {
    scope: &'static str,
    phases: Vec<PhaseTiming>,
    /// 失败的阶段在 `phases` 里的下标。
    failed: Option<usize>,
    /// 上一个阶段结束的时刻。失败落在两个阶段之间时，用它量那段空档。
    last_end: Option<std::time::Instant>,
}

/// 失败没有落在任何计时阶段里时补的那一行。
const UNTIMED_PHASE: &str = "（上一阶段之后、未单独计时的步骤）";

impl PhaseClock {
    fn new(scope: &'static str) -> Self {
        Self {
            scope,
            phases: Vec::new(),
            failed: None,
            last_end: None,
        }
    }

    /// 计时跑一段。**失败也记**：最该看耗时的恰恰是「跑了很久然后失败」的那一步。
    fn run<T>(&mut self, phase: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let started = std::time::Instant::now();
        let out = f();
        let millis = started.elapsed().as_millis() as u64;
        log::info!("{}阶段「{phase}」耗时 {millis} ms", self.scope);
        if out.is_err() {
            self.failed = Some(self.phases.len());
        }
        self.phases.push(PhaseTiming {
            phase: phase.to_string(),
            millis,
        });
        self.last_end = Some(std::time::Instant::now());
        out
    }

    /// 已知出错了、但没有哪个计时阶段失败时，补一行「未单独计时的步骤」标成失败。
    ///
    /// 不把每个可失败的小步骤都包进 `run`：那样成功页上会多出一堆 0.0 秒的行，
    /// 而且以后新加的步骤照样可能漏包。这里兜底，保证失败标记**恰好一个**、
    /// 而且落在它真正发生的位置——所以调用方要在跑回退阶段**之前**调它。
    /// 一个阶段都没跑过时什么也不做，与 [`Self::annotate`] 同口径。
    fn settle_failure(&mut self) {
        if self.failed.is_some() || self.phases.is_empty() {
            return;
        }
        let millis = self.last_end.map_or(0, |t| t.elapsed().as_millis() as u64);
        self.failed = Some(self.phases.len());
        self.phases.push(PhaseTiming {
            phase: UNTIMED_PHASE.to_string(),
            millis,
        });
    }

    /// 把耗时附在错误正文末尾。一个阶段都没跑过时原样返回。
    fn annotate(mut self, mut e: GitError) -> GitError {
        self.settle_failure();
        if self.phases.is_empty() {
            return e;
        }
        let total: u64 = self.phases.iter().map(|p| p.millis).sum();
        e.message.push_str(&format!(
            "\n\n各阶段耗时（共 {}）：\n",
            human_duration(total)
        ));
        for (i, p) in self.phases.iter().enumerate() {
            let mark = if self.failed == Some(i) {
                "   ← 在这一步失败"
            } else {
                ""
            };
            e.message.push_str(&format!(
                "  {}  {}{mark}\n",
                p.phase,
                human_duration(p.millis)
            ));
        }
        e
    }
}

/// `1234` → `1.2 秒`，`95000` → `1 分 35 秒`。与前端 `formatDuration` 逐字同一口径。
///
/// 只用整数运算、四舍五入：`{:.1}` 对 `1.25` 按银行家舍入给 `1.2`，而前端
/// `toFixed(1)` 给 `1.3`，两处会对不上。档位按取整之后的值切，否则 59.95 秒会
/// 显示成「60.0 秒」。
fn human_duration(millis: u64) -> String {
    let tenths = (millis + 50) / 100;
    if tenths < 600 {
        format!("{}.{} 秒", tenths / 10, tenths % 10)
    } else {
        let secs = (millis + 500) / 1000;
        format!("{} 分 {} 秒", secs / 60, secs % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::{human_duration, not_confirmed_error, PhaseClock};
    use crate::error::{GitError, Result};

    #[test]
    fn an_unconfirmed_deletion_blames_the_permission_only_when_it_is_one() {
        let files = ["Code/B.cs".to_string()];
        let forbidden =
            "账号没有权限读取这个地址：https://x/svn。svn 原话：svn: E170013: Unable to \
                         connect to a repository at URL 'https://x/svn'\nsvn: E175013: forbidden";
        let m = not_confirmed_error(&files, forbidden, "").message;
        assert!(
            m.contains("https://x/svn") && m.contains("开通读权限"),
            "{m}"
        );
        assert!(!m.contains("能连上 SVN 服务器"), "{m}");

        let down = "svn 原话：svn: E170013: Unable to connect\nsvn: E730061: refused";
        let m = not_confirmed_error(&files, down, "").message;
        assert!(m.contains("能连上 SVN 服务器"), "{m}");
        assert!(!m.contains("权限"), "{m}");
    }

    /// 第二轮 review：失败若发生在两个计时阶段之间（比如建临时索引），原来的
    /// 耗时表一个失败标记都没有，用户只会以为是表里最后那一步出的事。
    #[test]
    fn a_failure_outside_any_timed_phase_is_still_marked_where_it_happened() {
        let mut clock = PhaseClock::new("测试");
        clock.run("甲", || Ok(())).unwrap();
        // 未计时的步骤失败了；调用方随后照常跑回退阶段
        clock.settle_failure();
        let _ = clock.run("回退", || -> Result<()> { Ok(()) });

        let msg = clock.annotate(GitError::new("x", "出错了")).message;
        assert_eq!(msg.matches("← 在这一步失败").count(), 1, "实际：{msg}");
        let marked = msg.lines().find(|l| l.contains("← 在这一步失败")).unwrap();
        assert!(marked.contains("未单独计时"), "实际：{msg}");
        assert!(
            msg.find("未单独计时").unwrap() < msg.find("回退").unwrap(),
            "失败标在它真正发生的位置，即回退之前：{msg}"
        );
    }

    #[test]
    fn a_failure_inside_a_timed_phase_is_not_marked_twice() {
        let mut clock = PhaseClock::new("测试");
        let _ = clock.run("甲", || -> Result<()> { Err(GitError::new("x", "坏")) });
        clock.settle_failure();
        let msg = clock.annotate(GitError::new("x", "坏")).message;
        assert_eq!(msg.matches("← 在这一步失败").count(), 1, "实际：{msg}");
        assert!(!msg.contains("未单独计时"), "实际：{msg}");
    }

    /// 与 `tests/vitest/svnInit.test.ts` 的「耗时的显示」逐条对应——两侧必须给出同样的字。
    #[test]
    fn human_duration_matches_the_frontend_word_for_word() {
        for (ms, want) in [
            (0, "0.0 秒"),
            (1234, "1.2 秒"),
            (1249, "1.2 秒"),
            (1250, "1.3 秒"),
            (59_949, "59.9 秒"),
            (59_950, "1 分 0 秒"),
            (60_000, "1 分 0 秒"),
            (89_500, "1 分 30 秒"),
            (95_000, "1 分 35 秒"),
            (31 * 60_000 + 12_400, "31 分 12 秒"),
        ] {
            assert_eq!(human_duration(ms), want, "millis = {ms}");
        }
    }
}

/// 走完整个初始化向导。任何一步失败都会把本次创建的 `.git` 删干净。
///
/// 序列逐字照 spec §6.5：
///
/// ```text
/// P1–P5                      ← P1–P4 硬门槛，P5 命中只切 pinned 模式
/// git init -b svn/base       ← 显式指定，不吃 init.defaultBranch 的默认值
/// 生成 .git/info/exclude
/// 检查起作用的 .gitignore     ← 没给用户看过的、尊重时 `!` 多收的，拦下（2026-10-28 设计 §3）
/// 写入 .git/mygitclient.json
/// 纳入集合预检               ← git add 之前只读地问「将会收什么」，不一致即失败
/// 纳入集合核对（§6.3.1）      ← 临时索引，期望集合 vs ls-files，得到 TREE
/// 用该 TREE 录首个基线        ← rev 取自 P2 的 N；无父提交
/// git read-tree TREE         ← 对齐真实索引，**不带 -u**、不改磁盘
/// 基线体检（§6.8）            ← Lying 则整个回退
/// git checkout -b work       ← 立刻离开基线分支
/// ```
pub fn init_hybrid(req: &InitRequest) -> Result<InitReport> {
    init_hybrid_with(req, &GitignoreChoice::default())
}

/// 同 [`init_hybrid`]，带上用户在第 3 步对起作用的 `.gitignore` 做的选择。
pub fn init_hybrid_with(req: &InitRequest, choice: &GitignoreChoice) -> Result<InitReport> {
    let root = req.repo_root.as_str();

    // ⚠️ 这里是全项目唯一一处会 `remove_dir_all` 的代码，所以**自己再判一次**，
    // 不依赖上游调用点判对了。`backend_for` 在 1a 已经拦过一道，但那一道挡不住
    // 直接调用本函数的新入口。
    match detect_repo_kind(root) {
        RepoKind::SvnUninitialized => {}
        RepoKind::SvnHybrid => {
            return Err(GitError::new(
                "svn_already_initialized",
                "这个目录已经是混合仓库了（.git 与配置文件都在）。\
                 要重新建库请先自行处理已有的 .git。",
            ))
        }
        RepoKind::SvnSuspicious => {
            return Err(GitError::new(
                "svn_unconfigured_git",
                "这个 SVN 工作副本里已经有一个 .git，但没有本应用的配置文件。\
                 它可能是别人建的、或者上一次初始化留下的残骸。\
                 本应用不会碰它——请自行确认后处理。",
            ))
        }
        RepoKind::Git => {
            return Err(GitError::new(
                "svn_not_a_working_copy",
                "这个目录里没有 .svn，不是 SVN 工作副本。",
            ))
        }
    }

    let mut clock = PhaseClock::new("建库");
    match init_phases(req, choice, root, &mut clock) {
        Ok(mut report) => {
            report.timings = clock.phases;
            Ok(report)
        }
        Err(e) => Err(clock.annotate(e)),
    }
}

/// [`init_hybrid`] 判完目录类型之后的全部步骤。抽出来是为了让耗时在**任何**
/// `?` 早退时都能附到错误上，不必在每个返回点各补一次。
fn init_phases(
    req: &InitRequest,
    choice: &GitignoreChoice,
    root: &str,
    clock: &mut PhaseClock,
) -> Result<InitReport> {
    // 工作副本根的 URL 在一次运行里不会变，取一次传下去
    // （配置要写它，体检要拿它当基准）。
    //
    // 这两步**不计时**：都是瞬时的，而 `build_config` 失败的是用户的输入。
    // 一个阶段都还没计时，`annotate` 就原样返回错误——否则一条「白名单写错了」
    // 后面会跟一张耗时表，还把失败标在 svn info 上（第二轮 review）。
    let svn_url = working_copy_url(root)?;
    let mut cfg = build_config(&req.repo_root, &req.whitelist, &req.extensions, &svn_url)?;
    if choice.respect {
        // 选了「尊重」写版本 2：只认版本 1 的旧客户端会明确拒绝，而不是按「不尊重」
        // 的口径静默工作（设计 §4）
        cfg.respect_gitignore = true;
        cfg.version = RESPECT_GITIGNORE_VERSION;
    }

    // ---- 前置校验：全部在创建 .git **之前**，失败时无需回退 ----
    // 允许混合版本（分析 §10 Q4）：不做 P2，改读节点状态，录制时按文件记账
    let mut pre = clock.run("前置校验 P1–P4（svn status）", || {
        run_preflight_with(root, &cfg.whitelist, true)
    })?;
    // P5，命中不阻断
    let pinned = clock.run("检测钉死的 external（svn propget -R）", || {
        detect_pinned(root, &cfg.whitelist)
    })?;

    // ⚠️ **进入回退区之前，原子地「创建并占有」`.git`。**
    clock.run("占有 .git", || claim_git_dir(root))?;

    // ---- 从这里开始，失败必须删掉本次创建的 .git ----
    // 改过名的 `.gitignore` 记在这里而不是 build_repo 里：失败时要靠它逐个改回来
    // （反目标第 4 条），而 build_repo 的 `Err` 带不出它。
    let mut renamed: Vec<DisabledGitignore> = Vec::new();
    match build_repo(
        root,
        &mut cfg,
        choice,
        &mut pre,
        &svn_url,
        clock,
        &mut renamed,
    ) {
        Ok(built) => Ok(InitReport {
            // 映射的 floor：混合版本时就是最旧的那个文件 revision（分析 §6.1）
            node_rev: built.floor,
            baseline: built.baseline,
            health: built.health,
            pinned,
            timings: Vec::new(),
            gitignore: built.gitignore,
        }),
        Err(mut e) => {
            // 失败若不在任何计时阶段里，先把标记落在这里——放到回退之后再补，
            // 表上看起来就像是回退之后才出的错。
            clock.settle_failure();
            // 回退要删掉的 .git 里可能已经有 `git add` 写进去的几 GB 对象，
            // 这一步本身就可能很慢，必须算进耗时。它总是「成功」的（rollback
            // 自己吞掉删除失败），不会抢走前面那个失败阶段的标记。
            let mut failures = Vec::new();
            let _ = clock.run("回退（删除刚建的 .git）", || {
                // 两步互不依赖：改回失败照样删 .git，失败的那几个在下面点名
                failures = restore_gitignores(root, &renamed);
                rollback(root);
                Ok(())
            });
            // 改回失败不能静默（设计 §5）：点名，让用户手工处理
            if !failures.is_empty() {
                e.message.push_str(&format!(
                    "\n\n下面这些 .gitignore 没能改回原名，请手工处理：\n{}",
                    failures
                        .iter()
                        .map(|f| format!("  {f}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                ));
            }
            Err(e)
        }
    }
}

/// 一次录制的结果（计划 Task 5）：树、它的记账、录制时的节点状态、体检结论。
#[derive(Debug, Clone)]
pub struct Recorded {
    pub tree: String,
    pub map: BaseMap,
    /// R2 时读到的节点状态（含目录），按路径升序。
    pub nodes: Vec<NodeStatus>,
    /// 体检结论：`Verified` 或 `NotChecked`（`Lying` 与漏收都已在录制里拒绝）。
    pub health: Health,
    /// `S`：录制时换成服务器内容的路径（磁盘上有本地改动的）。部分自动跟进再体检一次时要用
    /// （[`confirm_tombstones`]），否则这些本地改动会被当成基线撒谎。
    pub explained: BTreeSet<String>,
}

/// 部分自动跟进（`svn_follow::partial_record`）的基线 floor 低于完整录制时，按它再体检一次，
/// 返回服务器确认已删除的新墓碑。
///
/// floor 降下来之后，floor 与原 floor 之间删掉的文件在新 floor 上服务器还有：旧基线带的墓碑、
/// 这次跟进删掉的、旧基线之后加进来又删掉的都可能是。完整录制只为原 floor 体检过，本地推不全，
/// 只能照录制的办法向服务器确认（独立 review 高 1、低 3）。
///
/// `explained` 是完整录制的 `S` 加上被留下的文件：后者在基线里是旧 revision 的内容，磁盘上是
/// 新的，不是撒谎。体检没过（撒谎、漏收、确认不成、没核对成）一律 `Err`，调用方放弃部分跟进。
pub(crate) fn confirm_tombstones(
    repo: &str,
    cfg: &SvnConfig,
    map: &BaseMap,
    explained: &BTreeSet<String>,
    nodes: &[NodeStatus],
) -> Result<BTreeMap<String, u64>> {
    const TAIL: &str = "这次没有部分跟进。";
    let svn_url = working_copy_url(repo)?;
    let scope = WScope::for_repo(repo, cfg)?;
    match check_baseline_map_with_nodes(
        repo,
        &svn_url,
        map,
        &scope,
        explained,
        ExplainedOrigin::JustRecorded,
        Some(nodes),
    )? {
        HealthMap::Excluded { files } => Err(excluded_error(&files, TAIL)),
        HealthMap::Unconfirmed { files, reason } => Err(not_confirmed_error(&files, &reason, TAIL)),
        HealthMap::Verified {
            health: Health::Verified { .. },
            new_gone,
        } => Ok(new_gone),
        HealthMap::Verified {
            health: Health::Lying { files },
            ..
        } => Err(lying_error(map, &files, TAIL)),
        HealthMap::Verified { health, .. } => Err(GitError::new(
            "svn_follow_partial",
            format!("部分跟进的基线没能向服务器核对（{health:?}），{TAIL}"),
        )),
    }
}

/// 录一个可能是混合版本的基线：R1–R3c（分析 §6.3）。**不建 commit、不动任何 ref**。
///
/// ```text
/// R1   P1（`~`）、P3、P4，加上 SVN 冲突与目录写锁（`run_preflight_with(.., true)`）
/// R2   沿用 R2a–R2c：脏条目换成 BASE、剔除未版本化的、核对纳入集合
///      → compute_map：floor + 单列文件（日志「映射取值」）
/// R3b  分组体检（JustRecorded）：Lying 拒绝；服务器上还在、工作副本里没有的拒绝（漏收）；
///      向服务器确认已删除的成为墓碑，并进映射
/// R3c  重读节点状态，按同一规则再算一次映射，必须与 R2 时相同
/// ```
///
/// `idx` 由调用方给：重建与初始化从空索引起步，S7 从 HEAD 树起步（spec §6.3.1）。
pub fn record_mixed(repo: &str, cfg: &SvnConfig, idx: &TempIndex) -> Result<Recorded> {
    record_mixed_as(repo, cfg, idx, RecordMode::Standalone)
}

/// 跟进的录制：同 [`record_mixed`]，两处不同（[`RecordMode::Follow`]）：
///
/// - 本地改过的文件先查 [`BaseBlobs`] 缓存：服务器版本与上次取的时候完全相同就直接用那个 blob，
///   不再 `svn cat`，并把这次用的 blob 记回缓存。每天整体 update 一次之后，每个长期改着没提交的
///   文件原来每次跟进都要起两个进程。
/// - **不做 R3c**。调用方必须在动任何 ref 之前、持同步锁重读一次节点状态，按同一规则重算映射并
///   与 [`Recorded::map`] 比较（`svn_follow::still_valid`）。理由见 [`RecordMode::Follow`]。
pub fn record_mixed_for_follow(repo: &str, cfg: &SvnConfig, idx: &TempIndex) -> Result<Recorded> {
    record_mixed_as(repo, cfg, idx, RecordMode::Follow)
}

fn record_mixed_as(
    repo: &str,
    cfg: &SvnConfig,
    idx: &TempIndex,
    mode: RecordMode,
) -> Result<Recorded> {
    let pre = run_preflight_with(repo, &cfg.whitelist, true)?;
    let svn_url = working_copy_url(repo)?;
    record_mixed_with(
        repo,
        cfg,
        &pre,
        idx,
        &svn_url,
        &mut PhaseClock::new("同步录制"),
        "基线没有推进。",
        mode,
    )
}

/// 录制由哪条流程发起。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordMode {
    /// 初始化、重建、更新：脏文件每次都取服务器内容，录完自己做 R3c。
    Standalone,
    /// 跟进：脏文件沿用 blob 缓存；R3c 交给发布前的锁内复核。
    ///
    /// # 为什么跟进可以不在这里做 R3c
    ///
    /// R3c 防的是「R2a 读节点状态之后，有人在 TortoiseSVN 里提交或更新，某个文件的 BASE 换了
    /// revision」：换成 BASE 的那批文件（`S`）体检不比，只有重读节点状态、发现映射变了才拦得住。
    /// 跟进在发布前还有一次同样的重读（`svn_follow::still_valid`，原来叫「R3c 的第三道」）：同一条
    /// 规则、同一份文件清单、同一个比较对象，只是时间更晚、而且拿着同步锁。BASE 一旦换了
    /// revision 不会自己换回去，这里看得到的变化那里一定也看得到，所以两次重读里留后一次就够。
    ///
    /// 省下的是一遍白名单的 `svn status` 全量扫描，用户机器上约 4 秒（日志
    /// `2026-11-14-follow-latency-decisions.md` 的 T2）。
    ///
    /// 其余入口录完就发布，后面没有第二次重读，必须留着自己的 R3c。
    Follow,
}

/// [`record_mixed`] 的本体。初始化与重建已经跑过 R1（`pre`，必须是 `allow_mixed` 的结果），
/// 不再跑第二遍；`tail` 接在拒绝文案里，说明此刻仓库处在什么状态。`mode` 见 [`RecordMode`]。
#[allow(clippy::too_many_arguments)] // 都是录制要的上下文；包成结构体只为过 lint，调用点反而更难读
fn record_mixed_with(
    repo: &str,
    cfg: &SvnConfig,
    pre: &Preflight,
    idx: &TempIndex,
    svn_url: &str,
    clock: &mut PhaseClock,
    tail: &str,
    mode: RecordMode,
) -> Result<Recorded> {
    let reuse = mode == RecordMode::Follow;
    let nodes = pre.nodes.as_deref().ok_or_else(|| {
        GitError::new(
            "svn_init",
            "录混合基线要用允许混合版本的前置校验结果（带节点状态），这里拿到的不是。这是实现缺陷。",
        )
    })?;
    // R2a–R2c，到写树之前为止。`excluded_ahead` 是体检要的被排除节点，磁盘一录完就准备好了
    // （常态是查 wc.db 的结果；查不了时是后台跑着的 `svn info -R`，见 `Indexed::excluded_ahead`）。
    // 下面任何一步提前返回，它在 drop 时等后台那条跑完，不留进程
    let Indexed {
        touched: explained,
        listed,
        mut excluded_ahead,
        mut diff_ahead,
        // 活到录制结束（含体检），drop 时等缓存写完
        blobs_saving: _blobs_saving,
    } = record_server_index_timed(repo, cfg, pre, idx, clock, reuse, reuse.then_some(svn_url))?;
    let scope = WScope::for_repo(repo, cfg)?;

    // 映射 + R3b。`files` 是基线树里的文件：映射的键取录出来的树（分析 §6.2：不从 status 推）。
    // 漏收的判定放在阶段**里面**：初始化的耗时表要把失败标在体检上。Lying 例外，先带着清单出来
    // （`Lied`），写树结束之后再核对是不是录制期间被改了（`explain_lying`）
    let mut audit = |files: &BTreeSet<String>, clock: &mut PhaseClock| {
        let recorded = compute_map(&pre.repos_root, &pre.uuid, files, nodes, BTreeMap::new())?;
        // 守卫活到体检结束：体检拿走提前准备好的那份，没拿走的随它作废
        let _excluded = match excluded_ahead.take() {
            Some(ahead) => Some(clock.run(
                "等被排除节点的扫描（wc.db / svn info -R）",
                || Ok(ahead.adopt()),
            )?),
            None => None,
        };
        // 守卫活到体检结束：没被体检取走的预跑结果（预测的清单对不上）随它作废
        let _diff_ahead = match diff_ahead.take() {
            Some(ahead) => Some(clock.run("等预跑的体检（svn diff）", || Ok(ahead.adopt()))?),
            None => None,
        };
        let checked = clock.run("基线体检（svn diff）", || {
            match check_baseline_map_with_nodes(
                repo,
                svn_url,
                &recorded,
                &scope,
                &explained,
                // 刚由 R2b 从 `svn cat -r BASE` 写进去；映射按节点 revision 记，BASE 就是那个
                // revision 的内容——这批路径由构造保证正确，不必报成「未覆盖」
                ExplainedOrigin::JustRecorded,
                Some(nodes),
            )? {
                HealthMap::Excluded { files } => Err(excluded_error(&files, tail)),
                // Review 1 第 1 条：没确认成的不能降成 NotChecked 放行
                HealthMap::Unconfirmed { files, reason } => {
                    Err(not_confirmed_error(&files, &reason, tail))
                }
                HealthMap::Verified {
                    health: Health::Lying { files },
                    ..
                } => Ok(Err(files)),
                HealthMap::Verified { health, new_gone } => Ok(Ok((health, new_gone))),
            }
        })?;
        Ok::<_, GitError>(match checked {
            Ok((health, new_gone)) => Ok((recorded, health, new_gone)),
            Err(files) => Err(Lied {
                map: recorded,
                files,
            }),
        })
    };

    let (tree, files, audited) = match mode {
        RecordMode::Standalone => {
            let tree = clock.run("写树（git write-tree）", || idx.write_tree(repo))?;
            let files = tree_files(repo, &tree)?;
            let audited = audit(&files, clock)?;
            (tree, files, audited)
        }
        // 跟进：写树与体检同时进行。写树要新建上百个松散对象，Windows 上每个几毫秒（实测与
        // fsync 设置无关），体检要等服务器，两者互不依赖。体检要的文件清单先取候选索引里的
        // （纳入集合核对刚读过，索引此后没再动），树写出来之后核对两份清单相同：映射的键仍然
        // 是录出来的树，只是先用后验
        RecordMode::Follow => {
            let (written, audited) = std::thread::scope(|s| {
                let writer = s.spawn(|| {
                    let started = std::time::Instant::now();
                    let tree = idx.write_tree(repo);
                    // 不进 `clock`（它在体检那个线程手里）；耗时只进开发日志
                    log::info!(
                        "同步录制阶段「写树（git write-tree）」耗时 {} ms（与体检并行）",
                        started.elapsed().as_millis()
                    );
                    tree
                });
                let audited = audit(&listed, clock);
                (writer.join(), audited)
            });
            // 报错的先后与串行时相同：写树失败先报。已知代价：写树失败时要等并行的体检返回
            // 才报得出来（服务器慢的话就是它的超时），串行时是立刻报
            let tree = written.map_err(|_| {
                GitError::new("svn_init", "写基线树的线程异常退出了。基线没有推进。")
            })??;
            let files = tree_files(repo, &tree)?;
            // 先比清单、再看体检的结论：清单对不上时，按候选索引算出来的映射与体检（不管是
            // 过了还是报了错）都不作数，按串行的口径（树里的文件）重来一遍
            let audited = if files == listed {
                audited?
            } else {
                // 目前没有已知的输入能走到这里
                log::warn!("候选索引的文件清单与写出来的树不一致，按树重新体检");
                audit(&files, clock)?
            };
            (tree, files, audited)
        }
    };
    // 两种模式到这里都没有别的线程在动候选索引了
    let (recorded, health, new_gone) = match audited {
        Ok(a) => a,
        Err(lied) => {
            return clock.run("核对被拦下的文件", || {
                Err(explain_lying(repo, cfg, idx, &lied.map, &lied.files, tail))
            })
        }
    };
    // 墓碑与 floor 的保留规则只在 compute_map 里写一处，合进去时再算一次
    let map = if new_gone.is_empty() {
        recorded.clone()
    } else {
        compute_map(&pre.repos_root, &pre.uuid, &files, nodes, new_gone)?
    };

    // R3c：纯本地。防的是 R2a 到此刻之间有人在 TortoiseSVN 里 commit / update，把某个
    // 文件的 BASE 推到了新 revision——那时 `svn cat -r BASE` 取回的是新内容，映射记的却是
    // 旧 revision（spec §16.1 末的竞态表）。体检通常已先一步拦下，这里是第二道。
    // 比较的是「按同一规则算出的映射」，不是逐节点 revision：局部 update 只推高没改过的
    // 文件时映射不变，录下的内容也仍然对。
    // 跟进不在这里做，交给发布前的锁内复核（见 `RecordMode::Follow`）
    if mode == RecordMode::Standalone {
        // 调用方开着扫描缓存时（`with_scan_cache`），这里必须读最新的节点状态
        crate::engine::svn_cli::forget_node_scans();
        let wcs = enumerate_wcs(repo, &cfg.whitelist)?;
        let now = read_node_status(repo, &cfg.whitelist, &wcs)?;
        match compute_map(&pre.repos_root, &pre.uuid, &files, &now, BTreeMap::new()) {
            Ok(again) if again == recorded => {}
            // 算不出来（文件在 status 里消失了）同样是录制期间被改了
            _ => return Err(moved_error(&recorded, tail)),
        }
    }

    Ok(Recorded {
        tree,
        map,
        nodes: nodes.to_vec(),
        health,
        explained,
    })
}

/// 记账给人看：单值时就是 `rN`。
fn describe_map(map: &BaseMap) -> String {
    if map.revs.is_empty() {
        format!("r{}", map.floor)
    } else {
        format!(
            "r{}（另有 {} 个文件按各自的 revision）",
            map.floor,
            map.revs.len()
        )
    }
}

fn listed(files: &[String]) -> String {
    let mut s: Vec<String> = files.iter().take(20).map(|f| format!("  - {f}")).collect();
    if files.len() > 20 {
        s.push(format!("  ……另有 {} 条未列出", files.len() - 20));
    }
    s.join("\n")
}

fn lying_error(map: &BaseMap, files: &[String], tail: &str) -> GitError {
    GitError::new(
        "svn_baseline_lying",
        format!(
            "基线体检没通过：磁盘内容与服务器上的 {} 不一致，共 {} 处。{tail}\n{}",
            describe_map(map),
            files.len(),
            listed(files)
        ),
    )
}

/// 体检拦下（`Health::Lying`）的文件，连同按哪份映射比的。先不转成错误：跟进模式下体检与写树
/// 并行，写树会改名候选索引，Windows 上同时读它可能让改名失败，核对（[`explain_lying`]）要等写树
/// 结束才做。
struct Lied {
    map: BaseMap,
    files: Vec<String>,
}

/// 录制被体检拦下的文件里，哪些是录制期间被改了（计划 2026-12-02-record-files-changed）。
#[derive(Debug, Default)]
pub struct ChangedDuringRecording {
    /// 磁盘上读不了（没了、正被独占着写），或者内容与录进候选索引的不同：`git add` 之后被改。
    pub content: BTreeSet<String>,
    /// 内容与录入相同，但 SVN 此刻说它有本地修改：前置校验的 status 之后、`git add` 之前被改，
    /// 录进去的就是改过的内容。
    pub svn: BTreeSet<String>,
}

impl ChangedDuringRecording {
    pub fn all(&self) -> BTreeSet<String> {
        self.content.union(&self.svn).cloned().collect()
    }
}

/// 核对体检拦下的 `files` 是不是录制期间被改了。`idx` 是这次录制的候选索引，必须已经没有别的
/// 线程在写（见 [`Lied`]）。
///
/// 一个文件算被改了，要满足下面任一条：
///
/// | 条件 | 怎么查 |
/// |---|---|
/// | 在候选索引里，磁盘上读不了（没了、正被独占着写） | 读文件 |
/// | 磁盘内容与录进候选索引的不同 | [`same_as_recorded`] 对比 [`TempIndex::blob_oids`] |
/// | SVN 此刻说它有本地修改 | 对它所在单元的根跑一次 `svn status`，不读扫描缓存 |
///
/// 不在候选索引里的（墓碑对应的文件在服务器上又出现了）不算：那是真问题。
///
/// # 为什么 status 跑在单元根上，不逐个文件问
///
/// svn.exe 按系统代码页取命令行参数，中文路径放上去变成 `?`：`svn status` 报 W155010 却退出 0、
/// 一条 entry 都没有（日志「计划没写的坑」实测），被改的中文文件会被静默当成干净；`status` 也不收
/// `--targets`。单元根是体检的 `svn diff` 本来就放在命令行上的写法。代价是遍历整个单元，所以只在
/// 内容比不出来的时候跑，而且只在被拦下时才走到这里。
pub fn changed_during_recording(
    repo: &str,
    cfg: &SvnConfig,
    idx: &TempIndex,
    files: &[String],
) -> Result<ChangedDuringRecording> {
    let mut out = ChangedDuringRecording::default();
    if files.is_empty() {
        return Ok(out);
    }
    let blobs = idx.blob_oids(repo)?;
    let mut rest: Vec<&String> = Vec::new();
    for (f, recorded) in files
        .iter()
        .filter_map(|f| blobs.get(f).map(|oid| (f, oid)))
    {
        if same_as_recorded(repo, f, recorded)? {
            rest.push(f);
        } else {
            out.content.insert(f.clone());
        }
    }
    if rest.is_empty() {
        return Ok(out);
    }
    let modified = modified_by_svn(repo, cfg, &rest)?;
    out.svn = rest
        .into_iter()
        .filter(|f| modified.contains(*f))
        .cloned()
        .collect();
    Ok(out)
}

/// 磁盘上的 `f` 此刻与录进候选索引的 blob（`recorded`）是不是同一份内容。
///
/// - 读不了算不同：不在了（`git add` 之后被删）、变成了目录、或者正被别的程序独占着写（代码生成工具，
///   独立 review 低-1）。原来整批 `hash-object` 时任何一个读不了都让整次核对失败，退回成
///   「基线体检没通过」，偏偏就是要修的那个场景。
/// - 先比原样字节的 blob（进程内算，不起进程）。比上了就是没动过：录进去的 blob 带着 CRLF 时（
///   `core.autocrlf` 开着、规则文件 `* -text` 又不在，`git add` 见索引里已有 CRLF 就不归一），按过滤
///   规则算的会归一成 LF、对不上（独立 review 中-1）。
/// - 再按 `git add` 的过滤规则算（[`hash_blob_dry`]，用的是刚读出的字节，不会读到更新的内容）。
fn same_as_recorded(repo: &str, f: &str, recorded: &str) -> Result<bool> {
    let bytes = match std::fs::read(std::path::Path::new(repo).join(f)) {
        Ok(b) => b,
        Err(e) => {
            log::info!("核对被拦下的文件：`{f}` 读不了（{e}），算录制期间被改了");
            return Ok(false);
        }
    };
    let raw = git2::Oid::hash_object(git2::ObjectType::Blob, &bytes)
        .map_err(|e| GitError::new("svn_init", format!("算 `{f}` 的 blob 失败：{e}")))?;
    if raw.to_string() == recorded {
        return Ok(true);
    }
    Ok(hash_blob_dry(repo, f, &bytes)? == recorded)
}

/// `files` 所在单元里 SVN 此刻说有本地修改的路径（仓库相对路径）。不在任何单元底下的文件不问。
fn modified_by_svn(repo: &str, cfg: &SvnConfig, files: &[&String]) -> Result<BTreeSet<String>> {
    use crate::engine::svn_cli::{chunk_targets, run_svn_fresh, MAX_TARGETS_CMDLINE};
    let units = enumerate_wcs(repo, &cfg.whitelist)?;
    let roots: BTreeSet<String> = files
        .iter()
        .filter_map(|f| crate::engine::svn_wc::unit_of(&units, f))
        .map(|(i, _)| crate::engine::svn_wc::peg_safe(units[i].wc_root.trim_end_matches('/')))
        .collect();
    // 空 target 的 svn status 会作用于整个工作副本
    if roots.is_empty() {
        return Ok(BTreeSet::new());
    }
    let roots: Vec<String> = roots.into_iter().collect();
    // 不带 `-v`：只列有改动的条目。`--ignore-externals`：单元各管各的，嵌套的 external 自己是单元
    let head = ["status", "--xml", "--ignore-externals", "--"];
    let mut modified = BTreeSet::new();
    for batch in chunk_targets(&head, &roots, MAX_TARGETS_CMDLINE) {
        let mut args: Vec<&str> = head.to_vec();
        args.extend(batch.iter().map(String::as_str));
        for e in crate::engine::svn_xml::parse_status_entries(&run_svn_fresh(repo, &args)?)? {
            // external 根只是一条标记；其余不是 normal 的（modified、missing、replaced……）都是改了
            if e.item != "normal" && e.item != "external" {
                modified.insert(e.path);
            }
        }
    }
    Ok(modified)
}

/// 体检拦下 `files` 之后给调用方的错误：全部都是录制期间被改了（[`changed_during_recording`]）的
/// 报 `svn_record_files_changed`，前端会自动再试；否则照旧 `svn_baseline_lying`。
///
/// 只有整次失败都能用「文件在变」解释时，自动重试才有意义；混着真问题、或者核对本身没做成，宁可
/// 停下。
pub fn explain_lying(
    repo: &str,
    cfg: &SvnConfig,
    idx: &TempIndex,
    map: &BaseMap,
    files: &[String],
    tail: &str,
) -> GitError {
    let found = match changed_during_recording(repo, cfg, idx, files) {
        Ok(f) => f,
        Err(e) => {
            log::warn!(
                "体检拦下 {} 个文件，核对它们是不是录制期间被改了没做成，按基线体检没通过报：{}",
                files.len(),
                e.message
            );
            return lying_error(map, files, tail);
        }
    };
    let changed = found.all();
    log::info!(
        "体检拦下 {} 个文件，{} 个在录制期间被改了（SVN 说有修改 {} 个、内容与录入不同 {} 个）：{}",
        files.len(),
        changed.len(),
        found.svn.len(),
        found.content.len(),
        files
            .iter()
            .take(5)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("、")
    );
    if !files.is_empty() && files.iter().all(|f| changed.contains(f)) {
        files_changed_error(files, tail)
    } else {
        lying_error(map, files, tail)
    }
}

/// 录基线的这几秒里文件被改了（代码生成工具正在写）。
///
/// 不以「不用处理」开头（独立 review 低-2）：初始化、重建、更新也报这个码，那里没有自动重试，要人
/// 再点一次。自动跟进的横幅由前端在还会自动再试时补上（`filesChangedRetry`）。
fn files_changed_error(files: &[String], tail: &str) -> GitError {
    GitError::new(
        "svn_record_files_changed",
        format!(
            "有 {} 个文件在录基线的这几秒里被改了（比如代码生成工具正在写），不是基线出了问题，\
             这次没用它们录基线。{tail}等它们写完再试一次就行。\n{}",
            files.len(),
            listed(files)
        ),
    )
}

/// 分析 §6.2「removed 必须经服务器确认才能变成墓碑」的另一半：服务器上还在。
fn excluded_error(files: &[String], tail: &str) -> GitError {
    GitError::new(
        "svn_baseline_excluded_paths",
        format!(
            "下面这些文件服务器上还在，工作副本里却没有，共 {} 处。{tail}\n{}\n\
             最常见的成因是它们被 `--set-depth=exclude`（TortoiseSVN 里的「Update to revision → \
             Exclude」）排除了，也可能是在外部只更新到了它们被删除的那个 revision、之后又被加回来。\
             录进基线会让它们从基线里消失、又不算删除，所以停下了。\
             请在 TortoiseSVN 里把它们所在的目录按「Fully recursive」更新回来，再试一次。",
            files.len(),
            listed(files)
        ),
    )
}

/// 体检该向服务器确认的没确认成（[`HealthMap::Unconfirmed`]）。
fn not_confirmed_error(files: &[String], reason: &str, tail: &str) -> GitError {
    let what = if files.is_empty() {
        String::new()
    } else {
        format!(
            "下面这些文件在基线的 revision 上存在、工作副本里却没有，共 {} 处：\n{}\n",
            files.len(),
            listed(files)
        )
    };
    let next = if read_denied(reason) {
        "请联系 SVN 管理员给这个账号开通读权限后再试一次。"
    } else {
        "请确认能连上 SVN 服务器后再试一次。"
    };
    GitError::new(
        "svn_baseline_unconfirmed",
        format!(
            "录制前要向 SVN 服务器确认一些文件是已经删除、还是被排除在工作副本之外，\
             这一步没做成：{reason}\n{what}\
             不确认就录，基线会把它们静默丢掉、也不记成删除，所以停下了。{tail}{next}"
        ),
    )
}

fn moved_error(map: &BaseMap, tail: &str) -> GitError {
    GitError::new(
        "svn_rebuild_revision_moved",
        format!(
            "录制过程中工作副本被外部改动了：开始时白名单是 {}，现在不是了。\
             录下来的内容会对应错误的 revision，所以中止了。{tail}\
             多半是 TortoiseSVN 那边刚提交或更新了一次，等它做完再试一次。",
            describe_map(map)
        ),
    )
}

/// 录出「**服务器 rN 的树**」（spec §16 R2a–R2c）。返回 `(TREE, S)`。
///
/// `S` 是本次**实际动过**的路径集合，交给体检当 §6.8.7 的 `S` 用。
///
/// # 三步
///
/// ```text
/// R2a  按 svn status 把脏条目分成 取回BASE / 剔除 / 不用动
/// R2b  先 git add -A 录下磁盘，再逐条改写成服务器内容
/// R2c  核对文件集合 == 服务器 rN 的 W-file 集合
/// ```
///
/// # 为什么不直接从服务器逐个取
///
/// 干净文件本来就等于服务器内容（`svn status` 说它是 pristine），绕道 `svn cat`
/// 取一遍只是白花几万次子进程调用。真正需要换的只有脏的那几条，而那正是
/// `svn status` 列出来的那份清单。
///
/// # `S` 必须恰好
///
/// 只有真正调用了 `replace_blob` / `remove_path` 的路径才进 `S`。非 W-file 的脏
/// 条目（比如白名单目录里一个未版本控制的 `.txt`）在树里本来就不存在，对它动手
/// 是 no-op——但把它记进 `S` 会让体检的 `D \ S` 变小，判据被悄悄削弱而没有任何
/// 测试会变红（spec §16.1）。
///
/// # 候选索引由调用方给
///
/// spec §6.3.1：「初始化 / Phase 1 R2 从空索引开始，其余录制入口从当前 HEAD 树
/// 开始」。`sync_in` 的 S7 属于后者。起点不同、后面的改写与核对完全相同，所以
/// 只把「从哪棵树起步」交出去。
pub fn record_server_tree_into(
    repo_root: &str,
    cfg: &SvnConfig,
    pre: &Preflight,
    idx: &TempIndex,
) -> Result<(String, BTreeSet<String>)> {
    // 同步（S7 / D7a）不报耗时，计时器用完即弃；`scope` 只决定开发日志里怎么称呼
    record_server_tree_timed(
        repo_root,
        cfg,
        pre,
        idx,
        &mut PhaseClock::new("同步录制"),
        false,
    )
}

/// [`record_server_tree_into`] 的本体，额外按子步骤计时。只有初始化把这份耗时
/// 交给用户——`git add` 是用户报告里最可疑的大头，必须单独拆出来。
fn record_server_tree_timed(
    repo_root: &str,
    cfg: &SvnConfig,
    pre: &Preflight,
    idx: &TempIndex,
    clock: &mut PhaseClock,
    reuse: bool,
) -> Result<(String, BTreeSet<String>)> {
    let Indexed { touched, .. } =
        record_server_index_timed(repo_root, cfg, pre, idx, clock, reuse, None)?;
    let tree = clock.run("写树（git write-tree）", || idx.write_tree(repo_root))?;
    Ok((tree, touched))
}

/// [`record_server_index_timed`] 的结果。
struct Indexed {
    /// `S`：本次实际动过的路径。
    touched: BTreeSet<String>,
    /// 候选索引里的文件清单（纳入集合核对读的那份）。
    listed: BTreeSet<String>,
    /// 体检要的被排除节点（`--set-depth=exclude`），磁盘一录完就准备好：常态是直接查 wc.db 的
    /// 结果，查不了时是后台跑着的 `svn info -R`（`svn_health::prefetch_excluded_nodes`）。只在
    /// 扫描缓存范围内（跟进的准备阶段）有；其余入口是 `None`，体检照常自己查。
    ///
    /// # 必须在磁盘录完之后才准备（查 wc.db 与起 svn 都一样）
    ///
    /// 它是发现「工作副本里被排除了、服务器上还在」的唯一手段（整单元 `svn diff` 不报被排除的
    /// 节点）。排在 `git add -A` 之前的话：扫描时目录还在 → 用户在 TortoiseSVN 里把它排除 →
    /// `git add` 时文件已经没了，录出的树少了这些文件，扫描却说没有被排除的节点，基线就静默
    /// 丢了它们、也没有墓碑（独立 review 2026-11-14 第 1 条）。排在录完之后，与原来「写完树再
    /// 扫」是同一个先后：这之后才发生的排除，树里还留着那些文件，纳入集合核对（重新遍历磁盘）
    /// 或下一次检测会看到。
    excluded_ahead: Option<ExcludedAhead>,
    /// 体检的 floor `svn diff`，同样在磁盘录完之后就在后台跑（`svn_health::prefetch_floor_diffs`，
    /// 先后的论证在那里）。只在跟进（`RecordMode::Follow`）里有。
    diff_ahead: Option<RunAhead>,
    /// blob 缓存在后台的那次写入（`BaseBlobs::save_in_background`）。只在跟进里有；调用方让它
    /// 活到录制结束，drop 时等它写完。
    blobs_saving: Option<Saving>,
}

/// R2a–R2c 到写树之前为止：候选索引已经是「服务器 rN 的树」的内容，并且过了纳入集合核对。
/// 调用方接着在**同一份** `idx` 上 `write_tree`。
///
/// 从 [`record_server_tree_timed`] 里拆出来，是为了让跟进把写树与体检并行
/// （`record_mixed_with` 的 `RecordMode::Follow`）；其余入口仍走那个函数，步骤与原来相同。
///
/// `ahead_url`：跟进时是 svnUrl，磁盘录完就预跑体检的 floor `svn diff`；其余入口 `None`。
fn record_server_index_timed(
    repo_root: &str,
    cfg: &SvnConfig,
    pre: &Preflight,
    idx: &TempIndex,
    clock: &mut PhaseClock,
    reuse: bool,
    ahead_url: Option<&str>,
) -> Result<Indexed> {
    let scope = WScope::for_repo(repo_root, cfg)?;
    let fixes = classify(&pre.dirty)?;
    // `S` 先算出来，再拿它驱动改写——**同一个集合**既决定动哪些路径，也交给体检。
    // 分两份算的话，两份迟早会不一致，而「体检那份更大」这个方向会悄悄削弱判据。
    let touched = explained_paths(&fixes, &scope)?;
    // 白名单里的嵌套 git 仓库：SVN 不管的整个排除、SVN 管的先放占位条目，否则被记成子模块指针
    let nested = NestedGit::from_dirty(repo_root, &pre.dirty);

    clock.run("录入磁盘内容（git add）", || {
        idx.add_all_nested(repo_root, &cfg.whitelist, &nested)?;
        // 「尊重 .gitignore」时，已在基线里、被后来的 .gitignore 挡住的文件 `add -A`
        // 收不到（从空索引起步时）。git 的语义是已跟踪文件不受 .gitignore 影响，
        // 不补回来基线会悄悄变小（设计 §4）。从 HEAD 起步时它们本来就在，再加一次无害。
        idx.add_paths(repo_root, &scope.hidden_tracked_on_disk()?)
    })?;
    // 磁盘录完了，体检要的扫描从这里起跑，与下面的改写、核对、写树并行
    let excluded_ahead = prefetch_excluded_nodes(repo_root, &cfg.whitelist);
    // 体检的 floor `svn diff` 同一时刻起跑（只在跟进里，见 `Indexed::diff_ahead`）
    let diff_ahead = ahead_url.and_then(|url| {
        let files = predicted_listing(repo_root, idx, &fixes, &touched)?;
        prefetch_floor_diffs(
            repo_root,
            url,
            &scope,
            &pre.repos_root,
            &pre.uuid,
            &files,
            pre.nodes.as_deref()?,
        )
    });

    let blobs_saving = clock.run("把本地改动换回服务器内容（svn cat）", || {
        rewrite_to_server(repo_root, pre, idx, &fixes, &touched, reuse)
    })?;

    // R2c：核对与录制**共用同一份候选索引**（spec §6.3.1），核对完之后在同一个
    // `idx` 上 `write_tree`——不得核对一次后又重新 add 另录一棵树。
    let listed = clock.run("纳入集合核对（git ls-files）", || {
        verify_include_set_listing(repo_root, idx, &scope, &fixes)
    })?;
    Ok(Indexed {
        touched,
        listed,
        excluded_ahead,
        diff_ahead,
        blobs_saving,
    })
}

/// 改写之后候选索引里会有哪些文件：此刻（`git add` 刚录完）的清单，加上要取回服务器内容的、
/// 去掉要剔除的。与 [`rewrite_to_server`] 用同一个筛法（`fixes` 里在 `touched` 中的），所以就是
/// 纳入集合核对随后读到的那份清单——体检拿它当文件清单（`RecordMode::Follow`）。
///
/// 只用来预跑体检（[`prefetch_floor_diffs`]）：猜错了只是预跑的命令对不上、体检自己再跑一遍。
/// 读不出索引时返回 `None`。
fn predicted_listing(
    repo_root: &str,
    idx: &TempIndex,
    fixes: &std::collections::BTreeMap<String, Fix>,
    touched: &BTreeSet<String>,
) -> Option<BTreeSet<String>> {
    let mut files = idx.ls_files(repo_root).ok()?;
    for (path, fix) in fixes.iter().filter(|(p, _)| touched.contains(*p)) {
        match fix {
            Fix::TakeBase => files.insert(path.clone()),
            Fix::Drop => files.remove(path),
        };
    }
    Some(files)
}

/// `path` 自己或最近的一个祖先在 `replaced` 里时返回它。
fn replaced_at_or_above<'a>(path: &str, replaced: &'a BTreeSet<String>) -> Option<&'a str> {
    let mut cur = path;
    loop {
        if let Some(r) = replaced.get(cur) {
            return Some(r.as_str());
        }
        cur = &cur[..cur.rfind('/')?];
    }
}

/// R2b 并行取服务器内容的线程数上限（计划 2026-11-08-svn-follow-batch Task 2），实际取它与
/// 机器核数的较小值（[`fetch_workers`]）。
///
/// 每个文件两个进程（`svn cat -r BASE` + `hash-object`），开销主要是起进程，用户机器上
/// 大半耗在安全软件的文件过滤驱动里（内核态 CPU），可以摊到多个核上。都是只读：`svn cat -r BASE`
/// 读 pristine 与 wc.db；`hash-object -w` 写对象是「临时文件 + 改名」。不开太多是为了
/// 不和用户手上的 IDE、TortoiseSVN 抢磁盘与 CPU。
///
/// 已知代价：同一时刻最多有这么多个文件的完整内容在内存里（原来是一个）。白名单按扩展名收的是
/// 代码类文件，单个通常很小。
const BASE_FETCH_WORKERS: usize = 6;

pub(crate) fn fetch_workers() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(BASE_FETCH_WORKERS)
}

/// R2b 的改写：脏条目换成服务器 rN 的内容，或从候选索引里剔除。
///
/// 原来逐条串行，每个取 BASE 的文件 4 个进程、每个剔除 1 个；2026-11-07 用户机器上一次跟进
/// 192 个脏文件单这一步约 65 秒。现在取数（每个文件 2 个进程）并行，写索引合成一次
/// [`TempIndex::apply_edits`]。录出的 tree 与原来逐条执行相同：编辑按 `fixes` 的路径顺序排，
/// 文件 / 目录冲突照旧报错（见 `apply_edits`）。
///
/// 任何一个文件取不到就整批报错、一条都不写；报的错与串行时相同，是路径顺序里第一个失败的
/// （见 [`run_parallel`]）。
fn rewrite_to_server(
    repo_root: &str,
    pre: &Preflight,
    idx: &TempIndex,
    fixes: &std::collections::BTreeMap<String, Fix>,
    touched: &BTreeSet<String>,
    reuse: bool,
) -> Result<Option<Saving>> {
    // 事故分析 6.2：自己或某个祖先是不带历史的替换，服务器上的旧内容取不到。文件走 TakeBase 会撞
    // E200009；目录底下重新加的子文件走 Drop 会静默少录（PR 116 遗留）。初始化与重建在 `git add`
    // 之前已经查过一次（`dry_run_before_add`）；同步 S7、交付 D7a、跟进没有那一步，这里是兜底
    refuse_replaced(pre, fixes, touched)?;
    // 不在 `touched` 里的不归 git 管，树里本来就没有它。见上面「`S` 必须恰好」。
    let todo: Vec<(&str, Fix)> = fixes
        .iter()
        .filter(|(path, _)| touched.contains(*path))
        .map(|(path, fix)| (path.as_str(), *fix))
        .collect();
    let cache = if reuse {
        let take: Vec<&str> = todo
            .iter()
            .filter(|(_, fix)| *fix == Fix::TakeBase)
            .map(|(path, _)| *path)
            .collect();
        BaseBlobs::load(repo_root, &take)
    } else {
        None
    };
    // 剔除不用取数，一并放进来只是为了按原顺序一一对上结果
    let oids = run_parallel(&todo, fetch_workers(), |(path, fix)| match fix {
        Fix::TakeBase => match cache.as_ref().and_then(|c| c.reusable(path)) {
            Some(oid) => Ok(Some(oid)),
            None => fetch_base_blob(repo_root, pre.node_rev, path).map(Some),
        },
        Fix::Drop => Ok(None),
    })?;
    // 缓存的写前复核要再跑一遍 `svn info` 与 `check-attr`，放到后台，与下面写索引、核对、写树、
    // 体检并行（日志 `2026-11-14-follow-overlap-decisions.md` T2）
    let saving = cache.map(|c| {
        let used: Vec<(String, String)> = todo
            .iter()
            .zip(&oids)
            .filter_map(|((path, _), oid)| Some((path.to_string(), oid.clone()?)))
            .collect();
        c.save_in_background(repo_root, used)
    });
    let edits: Vec<IndexEdit> = todo
        .iter()
        .zip(oids)
        .map(|((path, _), oid)| match oid {
            Some(oid) => IndexEdit::Put {
                path: path.to_string(),
                oid,
            },
            None => IndexEdit::Remove {
                path: path.to_string(),
            },
        })
        .collect();
    idx.apply_edits(repo_root, &edits)?;
    Ok(saving)
}

/// 用最多 `workers` 个线程对每一项跑 `f`，按 `items` 的顺序返回结果；任何一项失败就返回 `Err`。
///
/// # 报的错与串行时相同
///
/// 任务按下标从小到大领取，一项失败之后各线程不再领新任务，但已领的照常跑完。于是下标最小的那个
/// 失败项一定已被领走、跑完：它要么就是第一个报错的，要么下标比第一个报错的还小——而下标更小的
/// 在第一个报错的被领走之前就都已领完。返回的就是它的错误，即串行执行时会停下的那一项。
pub(crate) fn run_parallel<I: Sync, T: Send>(
    items: &[I],
    workers: usize,
    f: impl Fn(&I) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    let workers = workers.min(items.len());
    if workers <= 1 {
        return items.iter().map(&f).collect();
    }
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let slots: Vec<Mutex<Option<Result<T>>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                while !failed.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let got = f(item);
                    if got.is_err() {
                        failed.store(true, Ordering::Relaxed);
                    }
                    *slots[i].lock().unwrap_or_else(PoisonError::into_inner) = Some(got);
                }
            });
        }
    });
    let mut out = Vec::with_capacity(items.len());
    for slot in slots {
        match slot.into_inner().unwrap_or_else(PoisonError::into_inner) {
            Some(Ok(v)) => out.push(v),
            Some(Err(e)) => return Err(e),
            // 只会出现在某个失败项之后（失败之后没再领），而那个失败项已经先返回了
            None => {}
        }
    }
    Ok(out)
}

/// 一个文件：`svn cat -r BASE` 取字节，`hash-object --path` 写成 blob。
fn fetch_base_blob(repo_root: &str, node_rev: u64, path: &str) -> Result<String> {
    match cat_base(repo_root, path)? {
        // 失败重试一次（独立 review）：并行时内容相同的两个文件可能同时写同一个对象，
        // Windows 上改名撞上另一个进程或杀软开着的文件会报权限错。hash-object 是幂等的，
        // 重试拿到的是同一个 OID；串行时碰不到这种情形。
        BaseContent::Bytes(bytes) => {
            hash_blob(repo_root, path, &bytes).or_else(|_| hash_blob(repo_root, path, &bytes))
        }
        // 分类说「服务器上有」，服务器说「没有」。两边对不上时**停下**，
        // 不能自作主张把它当成 Drop 处理掉——那等于用一个猜测悄悄改变
        // 基线的内容集合。
        //
        // 文案不能只说「请重试」（事故分析 6.3）：工作副本不变时重试每次都停在同一处。
        // 不带历史的替换（原来最常见的原因）从 6.2 起在分类时就停下了
        // （`svn_dirty_replaced_without_history`），走到这里的是录制期间被外部改动，
        // 或者分类还不认识的工作副本状态。
        BaseContent::NotOnServer => Err(GitError::new(
            "svn_baseline_classification_conflict",
            format!(
                "`{path}` 按 svn status 是服务器上有的文件，但取它在服务器 r{node_rev} 上的内容时，\
                 svn 说它还没提交过，本地拿不到服务器上的那一版。\n\
                 如果录制过程中 TortoiseSVN 正在提交或更新，等它做完之后再试一次。\n\
                 工作副本不变而仍停在这里，说明这个文件处在本应用还不认识的状态\
                 （例如在 svn 里被删掉又重新添加过）：请在 TortoiseSVN 里把它提交，\
                 或者对它做「还原」，然后再试。"
            ),
        )),
    }
}

/// 原子地创建 `.git` 目录，作为「这次初始化拥有它」的凭据。
///
/// # 为什么不是「先判存在、再 `git init`」
///
/// 判断与创建是两次系统调用，中间的窗口足以让第二条请求也判出「不存在」。
/// 2026-09-15 在 fixture 上用两条线程实测，6 轮里命中 2 轮：
///
/// ```text
/// Err("git_cli / fatal: not a git repository …")
/// Err("git_cli / could not lock config file …/.git/config: File exists")
/// ```
///
/// ——两条请求**同时**在同一个 `.git` 上跑 `git init`，撞在 config 锁上双双失败，
/// 然后各自 `rollback`，把目录删回未初始化。更坏的交错是其中一条走完全程报了成功，
/// 另一条在 `publish_baseline` 的「该 ref 不该存在」前置条件上失败
/// （实测 `cannot lock ref 'refs/heads/svn/base': reference already exists`）
/// 并回退——`remove_dir_all` 删掉的就是**赢家刚建好的仓库**，而赢家那边界面上
/// 显示「初始化成功」。
///
/// `git init` 自己挡不住这件事：对已初始化的仓库它**以 exit 0 静默 re-init**
/// （实测还会 `warning: re-init: ignored --initial-branch=svn/base`，意味着
/// HEAD 会留在别人建库时的分支上）。
///
/// `std::fs::create_dir` 是一次系统调用，目标已存在时以 `AlreadyExists` 失败，
/// 「判断」与「占有」在其中不可分割。实测 `git init -b svn/base` 在一个**已存在的
/// 空 `.git` 目录**上照常工作（exit 0，HEAD 指向 `refs/heads/svn/base`），
/// 所以拿它当凭据不需要改动后面任何一步。
///
/// 这道判定必须留在**回退区之外**：放进 `build_repo` 的话，它自己的 `Err`
/// 就会触发 `rollback`，正好删掉那个刚发现的外来 `.git`。
///
/// 跨进程同样有效（用户自己在命令行跑 `git init`），因为它靠的是文件系统而不是
/// 进程内的锁。
fn claim_git_dir(root: &str) -> Result<()> {
    let git = std::path::Path::new(root).join(".git");
    match std::fs::create_dir(&git) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(GitError::new(
            "svn_unconfigured_git",
            "校验期间这个目录里出现了一个 .git（可能是另一个窗口、或者命令行建的）。\
             本应用不会碰它——请确认来源后再重试。",
        )),
        Err(e) => Err(GitError::new(
            "svn_init",
            format!("建不出 {} ：{e}", git.display()),
        )),
    }
}

/// 只读地问一遍 git「你会收哪些文件」。初始化与重建基线共用，都排在 `git add` 之前。
///
/// `git add` 要把白名单里每个文件哈希压缩一遍，大工程上要跑很久，跑完才发现
/// 被某个 `.gitignore` 挡掉了几百个文件、再整个回退，代价太大（2026-10-27
/// 用户报告约半小时）。最终核对照留，这一道只负责早点失败。
///
/// 脏清单修正必须与录制用同一套算法（`classify` + `explained_paths`），
/// 见 `dry_run_include_set` 的说明。两者都是纯内存计算，算两遍不费事。
fn dry_run_before_add(
    root: &str,
    cfg: &SvnConfig,
    pre: &Preflight,
    clock: &mut PhaseClock,
) -> Result<()> {
    clock.run("纳入集合预检（git ls-files）", || {
        let scope = WScope::for_repo(root, cfg)?;
        let fixes = classify(&pre.dirty)?;
        let touched = explained_paths(&fixes, &scope)?;
        // 6.2 第 2 轮 review M-a：在 `git add` 之前就停，大工程上 add 要跑很久
        refuse_replaced(pre, &fixes, &touched)?;
        let nested = NestedGit::from_dirty(root, &pre.dirty);
        dry_run_include_set(root, &scope, &fixes, &touched, &nested)
    })
}

/// 归 git 管的脏路径里，自己或某个祖先是不带历史的替换时停下（事故分析 6.2）。
///
/// 一次预扫，不边取内容边判：逐条改写时排在前面的路径可能先撞上别的错误（第 2 轮 review L-a）。
fn refuse_replaced(
    pre: &Preflight,
    fixes: &std::collections::BTreeMap<String, Fix>,
    touched: &BTreeSet<String>,
) -> Result<()> {
    let replaced = replaced_without_history_paths(&pre.dirty);
    if replaced.is_empty() {
        return Ok(());
    }
    for path in fixes.keys().filter(|p| touched.contains(*p)) {
        if let Some(root) = replaced_at_or_above(path, &replaced) {
            return Err(replaced_without_history(path, root));
        }
    }
    Ok(())
}

/// `git init` 之后的全部步骤。抽出来是为了让**唯一的**回退点长在一个地方——
/// 中间任何一步 `?` 早退都走同一条 `Err` 分支，不会漏掉某条路径忘了回退。
fn build_repo(
    root: &str,
    cfg: &mut SvnConfig,
    choice: &GitignoreChoice,
    pre: &mut Preflight,
    svn_url: &str,
    clock: &mut PhaseClock,
    renamed: &mut Vec<DisabledGitignore>,
) -> Result<Built> {
    clock.run("建仓库、写规则（git init）", || {
        // `-b svn/base` 必须显式给：不给的话吃 `init.defaultBranch`，用户配成什么
        // 都有可能，而后面每一处都按 `svn/base` 这个名字找基线。
        run_git(root, &["init", "-b", BASELINE_BRANCH])?;
        // 配置**不在这里写**：「尊重 / 改名」的结果要等下一阶段才定（设计 §4、§5）。
        write_exclude(root, &generate_exclude(&cfg.whitelist, &cfg.extensions))?;
        // **必须在 `record_server_tree` 之前。** 这条规则决定 `git add` 与
        // `hash-object --path` 读磁盘时跑不跑行尾过滤器，也就决定了第一个基线里
        // blob 长什么样。放到录制之后等于建库当场就造出一个需要迁移的旧形状基线
        // ——而那种基线的故障是潜伏的：stat cache 会让 `git status` 一开始假报
        // 干净，等某个文件的 mtime 被碰一下才单独冒出来（spec §7.3.0）。
        write_attributes(root)?;
        Ok(())
    })?;

    // 起作用的 `.gitignore`（设计 §3）。在刚建的真仓库里查——exclude 已经写好，裁决与之后
    // 录制时完全一致。第 2 步用探针查过一次，但那之后磁盘可能变了，这里以此刻为准。
    let mut conflicts = clock.run(
        "检查起作用的 .gitignore（git check-ignore）",
        || {
            let fixes = classify(&pre.dirty)?;
            let scan = scan_tree(root, &cfg.whitelist)?;
            let conflicts = detect_conflicts(
                &GitCtx::Repo(root),
                root,
                &scan,
                &cfg.whitelist,
                &cfg.extensions,
                &fixes,
            )?;
            check_gitignore_choice(&conflicts, choice)?;
            Ok(conflicts)
        },
    )?;
    // 不尊重：把起作用的 `.gitignore` 改名停用（设计 §5）。在回退区里、`git add` 之前；
    // 失败时由 init_phases 按 `renamed` 逐个改回。
    //
    // **按轮进行。** git 不进入已被忽略的目录，外层改名之后内层的 `.gitignore` 才开始
    // 起作用。每改完一轮立刻按同一口径重查：冒出来的若在用户确认过的清单里（第 2 步
    // 模拟停用时已经列出来了），接着改；不在的，全部改回、送回第 3 步。
    if !choice.respect && !conflicts.is_empty() {
        clock.run("停用起作用的 .gitignore（改名）", || {
            let mut round = conflicts.clone();
            for _ in 0..MAX_RENAME_ROUNDS {
                disable_round(root, &round, pre, renamed)?;
                let fixes = classify(&pre.dirty)?;
                let scan = scan_tree(root, &cfg.whitelist)?;
                let again = detect_conflicts(
                    &GitCtx::Repo(root),
                    root,
                    &scan,
                    &cfg.whitelist,
                    &cfg.extensions,
                    &fixes,
                )?;
                if again.is_empty() {
                    return Ok(());
                }
                let unseen: Vec<&GitignoreConflict> = again
                    .iter()
                    .filter(|c| !choice.acknowledged.contains(&c.path))
                    .collect();
                if !unseen.is_empty() {
                    return Err(unconfirmed_error(&unseen));
                }
                round = again
                    .into_iter()
                    .map(|mut c| {
                        c.active_after_rename = true;
                        c
                    })
                    .collect();
                conflicts.extend(round.iter().cloned());
            }
            Err(GitError::new(
                "svn_gitignore_rename",
                format!(
                    "改名停用了 {MAX_RENAME_ROUNDS} 轮还在冒出新的起作用的 .gitignore，\
                     目录结构不正常，停下来了。请先手工处理这些 .gitignore。"
                ),
            ))
        })?;
        // 记进配置，便于以后排查——完成页只显示一次（设计 §5）
        cfg.disabled_gitignores = renamed.clone();
    }
    let outcome = GitignoreOutcome {
        respected: choice.respect,
        conflicts,
        disabled: renamed
            .iter()
            .map(|r| RenamedGitignore {
                from: display_path(root, &r.from),
                to: display_path(root, &r.to),
            })
            .collect(),
    };

    clock.run("写配置", || write_config(root, cfg))?;

    // 规则写好之后、`git add` 之前
    dry_run_before_add(root, cfg, pre, clock)?;

    // R2a–R3c：录出各文件在服务器上的那一版（可能是混合版本，分析 §10 Q4）。首个基线从
    // **空**索引起步。体检在这里面、发布之前：Lying 或漏收时此刻还没建工作分支，整个回退
    // 代价最小（spec §6.8.5）。初始化没有旧映射，floor 组里提交删除留下的 D 由体检向服务器
    // 确认后记成墓碑（分析 §6.3）
    let idx = TempIndex::empty(root)?;
    let rec = record_mixed_with(
        root,
        cfg,
        pre,
        &idx,
        svn_url,
        clock,
        "继续下去会得到一个从一开始就在撒谎的基线，所以整个回退了。",
        RecordMode::Standalone,
    )?;
    let tree = rec.tree.clone();

    // 首个基线**无父提交**；`expected_old = None` 表示「这个 ref 现在不该存在」，
    // 刚 `git init` 出来的仓库正是如此。记账的 Repository Root 不是工作副本 URL（spec §6.4.1）
    let baseline = clock.run("发布基线（git commit-tree）", || {
        publish_baseline(root, &tree, None, &rec.map, None)
    })?;

    // 对齐真实索引（spec §6.3.1）。**不带 `-u`**：绝不能用基线内容去覆盖磁盘。
    //
    // 这一步不能省：此刻 HEAD 已经附着在 svn/base 上并解析到刚才那个 commit，
    // 而真实索引还是空的——不对齐的话 `git status` 会把每个 W-file 都显示成
    // 「已删除」，用户一打开就看到满屏红色。
    //
    // §16.1 之后这一步还多了一层意义：基线树是**服务器内容**，磁盘上是用户改过的
    // 内容，两者故意不同。对齐索引之后 `git status` 显示的恰好就是用户原有的那些
    // 本地 SVN 修改（`M` → 已修改、`?` → 未跟踪、`D` → 已删除），第一眼就是对的。
    // 带 `-u` 会把这些改动**抹掉**——那是本期最不能犯的错。
    clock.run("对齐索引（git read-tree）", || {
        run_git(root, &["read-tree", &tree])
    })?;

    // 刚 read-tree 出来的条目没有 stat（全是 0），不补的话之后每次 status 都要把
    // 白名单里的文件全部重新哈希一遍，而客户端读状态走的 libgit2 只读不回写，
    // 这个慢永远不会自愈（2026-10-28 现场：一万五千个文件冷缓存 53 秒）。
    // 只这一次付全量哈希的代价，之后同步换索引会沿用这里填好的 stat
    // （`svn_baseline::swap_index_to_tree`）。
    //
    // 失败策略见 `refresh_index_stat`：只记 warning、不让建库失败。
    clock.run("刷新索引 stat（git update-index --refresh）", || {
        refresh_index_stat(root);
        Ok(())
    })?;

    // 立刻离开基线分支（spec §6.5 最后一步）。
    clock.run("切到工作分支（git checkout）", || {
        run_git(root, &["checkout", "-b", WORK_BRANCH])
    })?;
    Ok(Built {
        baseline,
        floor: rec.map.floor,
        health: rec.health,
        gitignore: outcome,
    })
}

/// [`build_repo`] 成功时交给 [`init_phases`] 的东西。
struct Built {
    baseline: String,
    floor: u64,
    health: Health,
    gitignore: GitignoreOutcome,
}

/// 第 3 步的选择与此刻查到的冲突对得上吗（设计 §3「点建库之后」那张表）。
///
/// - 有用户**没看过**的 → 拦下，回到第 3 步重新确认。用户永远不会遇到
///   「没看过就被改了名」的文件，也不会遇到「没看过就按它少收了文件」（反目标第 1 条）。
/// - 尊重且有 `!` 多收 → 拦下并点名那一行：「尊重」只做减法。
fn check_gitignore_choice(conflicts: &[GitignoreConflict], choice: &GitignoreChoice) -> Result<()> {
    let unseen: Vec<&GitignoreConflict> = conflicts
        .iter()
        .filter(|c| !choice.acknowledged.contains(&c.path))
        .collect();
    if !unseen.is_empty() {
        return Err(unconfirmed_error(&unseen));
    }
    if choice.respect {
        let mut lines = Vec::new();
        for c in conflicts {
            for r in c.rules.iter().filter(|r| r.effect == RuleEffect::Includes) {
                lines.push(format!(
                    "{} 第 {} 行 `{}` 会把你没选的文件拉进 git（{} 个，例如 {}）",
                    c.full_path,
                    r.line,
                    r.pattern,
                    r.count,
                    r.samples.join("、")
                ));
            }
        }
        if !lines.is_empty() {
            return Err(GitError::new(
                "svn_gitignore_includes",
                format!(
                    "{}\n「尊重」只允许 .gitignore 少收文件、不允许多收。\
                     请取消勾选，或先修改这一行。",
                    lines.join("\n")
                ),
            ));
        }
    }
    Ok(())
}

/// 改名停用一轮：受版本控制的一个都不改、直接拦下；其余逐个改名，并把新名字以「未版本
/// 控制」补进脏清单。
fn disable_round(
    root: &str,
    round: &[GitignoreConflict],
    pre: &mut Preflight,
    renamed: &mut Vec<DisabledGitignore>,
) -> Result<()> {
    let versioned: Vec<String> = round
        .iter()
        .filter(|c| c.versioned)
        .map(|c| format!("  {}", c.full_path))
        .collect();
    if !versioned.is_empty() {
        return Err(GitError::new(
            "svn_gitignore_versioned",
            format!(
                "下面的 .gitignore 受 SVN 版本控制，是团队提交的规则，本应用不会改它：\n{}\n\
                 请勾选「尊重已有的 .gitignore 规则」，或先和团队确认。什么都没改。",
                versioned.join("\n")
            ),
        ));
    }
    for c in round {
        let to = disable_gitignore(root, &c.path)?;
        // 新名字是一个**未版本控制**的文件（受控的上面已经拦下了），而 svn 脏清单
        // 是改名之前读的、里面没有它。扩展名为 `*` 时它是 W-file，不补进清单就会
        // 被当成「服务器上有」录进基线——基线里多一个服务器上没有的文件，而
        // `svn diff` 看不见未版本控制文件，体检拦不住（2026-10-29 真实窗口验证发现）。
        // 补成 `?`，录制、预检与体检都从这同一份清单算修正。
        pre.dirty.push(StatusEntry {
            path: to.clone(),
            item: "unversioned".to_string(),
            props: "none".to_string(),
            wc_locked: false,
            revision: None,
            copied: false,
            schedule: None,
        });
        renamed.push(DisabledGitignore {
            from: c.path.clone(),
            to,
        });
    }
    Ok(())
}

/// 「有你没看过的 `.gitignore`」——第 2 步之后才出现的，或改名之后才开始起作用的。
fn unconfirmed_error(unseen: &[&GitignoreConflict]) -> GitError {
    let list: Vec<String> = unseen
        .iter()
        .map(|c| format!("  {}", c.full_path))
        .collect();
    GitError::new(
        "svn_gitignore_unconfirmed",
        format!(
            "发现了你在上一步没看到的 .gitignore：\n{}\n\
             什么都没改，刚建的 .git 已删除。请看一下新的清单，重新确认后再建库。",
            list.join("\n")
        ),
    )
}

/// 行尾规则的安装状态（spec §7.3.0）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EolStatus {
    /// `.git/info/attributes` 里有没有我们写的那条规则。
    pub rule_installed: bool,
    /// 要不要走一次迁移。
    ///
    /// 等价于 `!rule_installed`——规则没装，说明这个仓库的基线是在旧的行尾设置
    /// 下录的。**判据只能是这个**：spec §7.3.0 实测，翻完设置之后 `git status`
    /// 会因为 git 的 stat cache 假报 0 个脏文件，要等某个文件的 mtime 被碰一下
    /// 才单独冒出来。拿「现在看着没事」当判据必然漏判。
    ///
    /// 两个字段值恒定互补，看起来冗余，但前端要分别用：一个决定横幅挂不挂，
    /// 一个用在文案里。留两个字段比让前端自己取反更难写错。
    pub needs_migration: bool,
}

/// 读出行尾规则的安装状态。**纯读，一个字节都不写。**
pub fn eol_status(repo_root: &str) -> Result<EolStatus> {
    if detect_repo_kind(repo_root) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库。",
        ));
    }
    let installed = has_eol_rule(repo_root);
    Ok(EolStatus {
        rule_installed: installed,
        needs_migration: !installed,
    })
}

/// 重建基线的结果。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RebuildReport {
    /// 新记账的 floor：单值时就是那个 N（计划 Task 5 起可能是混合版本，见 `base`）。
    pub node_rev: u64,
    /// 重建前基线指向谁。**空串**表示基线丢失后从零录的，没有旧基线
    /// （[`rebuild_or_recover_baseline`]，第 70 条）。
    pub old_baseline: String,
    /// 重建后指向谁。同一棵 tree 也会产出新的 commit（spec §6.3.1）。
    pub new_baseline: String,
    pub health: Health,
    /// 新记账的摘要：`newer` / `gone` 都是 0 时就是单值、旧格式。
    pub base: BaseMapSummary,
}

/// 行尾迁移：装上规则 + 按新规则重录基线（spec §7.3.0「迁移」）。
///
/// # 为什么是一条命令，不是「装规则」「重建」两步
///
/// 规则决定 git 读磁盘时跑不跑行尾过滤器，而基线 blob 的形状是**录制时**定下的。
/// 只装规则不重建，仓库就停在「基线是旧形状、工作树按新规则读」的状态上，而
/// `git status` 因为 stat cache 暂时还报干净——等某个文件的 mtime 被碰一下
/// （编辑一次、`svn update` 一次）它才单独冒出来。用户看到的是「文件一个一个地
/// 无故变脏」，比一次性报错难查得多。那不是一个可以让用户停留的状态。
///
/// # 失败时必须把规则还原
///
/// 同理：重建没成，规则就不能留着，否则留下的正是上面那个潜伏状态。回滚用
/// [`write_attributes`] 返回的原始字节，用户自己原有的 attributes 也能逐字节还回去。
///
/// # 为什么光重录基线不够 —— 三样东西必须一起换形状
///
/// 2026-09-24 独立 review 发现并实测确认：`rebuild_baseline` 按设计**全程不动
/// HEAD 和真实索引**（R1–R5 的核心约束），所以它只把 `svn/base` 换成了新形状。
/// 而 Phase 1 建库时，`build_repo` 是靠一句 `read-tree` 把**真实索引**也对齐的，
/// 工作分支 tip 又恰好指向那个基线 commit —— 也就是说真实的 Phase 1 仓库里，
/// **基线树、工作分支 tip、真实索引三样同时是旧形状**。
///
/// 只换第一样的后果，正是本函数声称要消灭的那个潜伏故障：
///
/// ```text
/// 迁移后 git status  →  M Code/Nat.cs     ← 内容一个字没改，只是索引里的 blob 还是 LF
/// git diff svn/base HEAD → Code/Nat.cs    ← Phase 3 会把这批纯行尾差异提交进 SVN
/// ```
///
/// 所以迁移成功后必须把工作分支与真实索引一起搬到新基线上。
///
/// # 工作分支上有自己的提交时，本期拒绝
///
/// 那些 commit 里的 blob 是旧形状，**移一下 ref 修不了它们**——要修得逐路径把
/// 内容转成新的行尾形态，而目标形态只能靠数 `\r\n` 猜。猜错就是改坏用户已有的
/// 提交，这是本项目最保守的那一类操作。
///
/// 2026-09-24 实测推翻了一个看似现成的办法：`git add --renormalize`（以及它背后
/// 的 `cat-file --filters`）给出的是「git 会往磁盘写什么」，在 `autocrlf=true`
/// 下**所有文本文件都是 CRLF**；而磁盘的真实形态由 SVN 决定。一个 SVN 存 LF 的
/// 文件会被它改成 CRLF，凭空造出一批新的假阳性。
///
/// 「把一个分支重放到新基线上」本来就是 Phase 2 `sync_in` S9 的职责，那里有
/// rebase 和完整的冲突解决流程兜底。本期不在这里另造一套会猜错的转换逻辑，
/// 而是**在动任何东西之前**拒绝，并说清原因。
/// 迁移期间的仓库级互斥锁。
///
/// # 为什么必须有
///
/// 2026-09-25 PR #45 第二轮 review。`has_eol_rule` 判定、写规则、重建基线之间
/// 原先没有互斥，两条请求（两个仓库标签页各有一条横幅，命令又都是
/// `#[tauri::command(async)]` 跑在线程池上）可以同时通过判定：
///
/// ```text
/// A 写规则，记下 previous = None（原本没有这个文件）
/// B 写规则，记下 previous = A 刚写的那份
/// B 抢先 publish 基线 → 成功
/// A 的 publish 撞上旧值守卫失败 → 按 previous = None 把文件删掉
/// B 一路成功返回
/// ```
///
/// 结果是 B 告诉用户「迁移成功」，而规则文件已经被 A 的回滚删了——仓库恰好停在
/// 这一期要消灭的那个潜伏状态上。**这不是推演**：`two_concurrent_migrations_…`
/// 那条测试在没有本锁的实现上第 1 轮就复现了它。
///
/// # 与 [`IndexLock`] 分工不同，两把都要
///
/// 这把挡的是**本应用自己的**并发调用。挡不住外部 git 工具——它们不看我们的锁，
/// 那一段由 `swap_index_to_tree` 持有的 git 自己的索引锁负责。
struct MigrationLock {
    path: std::path::PathBuf,
}

impl MigrationLock {
    fn acquire(repo_root: &str) -> Result<Self> {
        let path = git_dir(repo_root)?.join("mygitclient-migrate.lock");
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => Ok(Self { path }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(GitError::new(
                "svn_migrate_busy",
                format!(
                    "这个仓库上已经有一次行尾迁移在进行中。请等它结束后再看；\
                     如果确认没有迁移在跑，那是上一次中途退出留下的残锁——\
                     此时仓库可能停在半迁移状态，建议先检查 `git status` 与 \
                     `git log svn/base -1`，确认无误后手工删掉 {} 再重试。",
                    path.display()
                ),
            )),
            Err(e) => Err(e.into()),
        }
    }
}

impl Drop for MigrationLock {
    fn drop(&mut self) {
        // Drop 里不能 panic（展开途中 panic 会直接 abort）。
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn migrate_eol(repo_root: &str) -> Result<RebuildReport> {
    // 这一条必须在拿锁**之前**：锁文件要落在 `.git` 里，而这里正是在判断
    // `.git` 存不存在。顺序反过来的话，对着一个普通目录调用会先撞上 git 的错，
    // 用户拿到的就不是「这不是混合仓库」这句话了。纯文件系统读，无竞态。
    if detect_repo_kind(repo_root) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库，没有基线可迁移。",
        ));
    }
    // **随后立刻拿锁**，在读 `has_eol_rule` 之前——判定与动手之间只要有缝，
    // 两条请求就会双双通过判定（见 `MigrationLock` 的文档注释）。
    let _lock = MigrationLock::acquire(repo_root)?;

    if has_eol_rule(repo_root) {
        return Err(GitError::new(
            "svn_eol_already_migrated",
            "行尾规则已经装好了，不需要再迁移一次。\
             重建会移动基线指针，没有理由时不该动它。",
        ));
    }
    // **在写任何东西之前**判定能不能对齐。全或全无：拒绝时磁盘一个字节没动。
    let branch = check_can_align(repo_root)?;

    let previous = write_attributes(repo_root)?;
    let report = match rebuild_baseline(repo_root) {
        Ok(r) => r,
        Err(e) => {
            // 回滚失败不能把原来那个错盖掉：用户要先知道重建**为什么**没成。
            // 两个都失败时把回滚的情况附在消息里——否则仓库真的停在「规则装了
            // 但基线是旧的」状态上，而界面此后会因为 has_eol_rule 报 true 而
            // 不再提示迁移，等于无人知晓。
            return Err(match restore_attributes(repo_root, previous.as_deref()) {
                Ok(()) => e,
                Err(re) => GitError::new(
                    &e.code,
                    format!(
                        "{}\n\n另外：还原 .git/info/attributes 也失败了（{}）。\
                         这个仓库的基线现在是旧形状、而行尾规则已生效，\
                         请手工删掉 .git/info/attributes 后重试。",
                        e.message, re.message
                    ),
                ),
            });
        }
    };

    if let Err(e) = align_branch(repo_root, &branch, &report) {
        // 对齐没成 ⇒ 把基线也退回去，别留下「基线新、分支旧」这个半迁移状态。
        // `update-ref` 带旧值守卫：基线被外部改动过就不动它，如实报出来。
        let undo = run_git(
            repo_root,
            &[
                "update-ref",
                "refs/heads/svn/base",
                &report.old_baseline,
                &report.new_baseline,
            ],
        );
        // 两个回滚都要做，且**都不能吞错误**：吞掉的那个恰好是用户此后无从察觉的
        // 那种——界面会因为 `has_eol_rule` 报 true 而不再提示迁移。
        let restored = restore_attributes(repo_root, previous.as_deref());
        let mut msg = e.message.clone();
        if let Err(ue) = undo {
            msg.push_str(&format!(
                "\n\n另外：把基线退回旧 commit 也失败了（{}）。\
                 仓库现在是「基线已换新形状、工作分支还是旧形状」的半迁移状态，\
                 请手工执行 `git update-ref refs/heads/svn/base {}` 后重试。",
                ue.message, report.old_baseline
            ));
        }
        if let Err(re) = restored {
            msg.push_str(&format!(
                "\n\n另外：还原 .git/info/attributes 也失败了（{}）。\
                 行尾规则现在是生效的，而基线不是按它录的，\
                 请手工删掉 .git/info/attributes 后重试。",
                re.message
            ));
        }
        return Err(GitError::new(&e.code, msg));
    }
    Ok(report)
}

/// `git rev-list --count <range>`。数不出来时返回 0 —— 这个数字只进错误文案，
/// 不参与任何判定，拿它当判据才需要把失败区分出来。
fn rev_count(repo_root: &str, range: &str) -> Result<u32> {
    let (code, out) = run_git_code(repo_root, &["rev-list", "--count", range])?;
    if code != 0 {
        return Ok(0);
    }
    Ok(out.trim().parse().unwrap_or(0))
}

/// 迁移前置：能不能把工作分支与真实索引一起搬到新基线上？返回分支名。
///
/// 四条都必须成立，任一不成立就**在动任何东西之前**拒绝（见 [`migrate_eol`]
/// 的文档注释）。判据全部是纯读。
fn check_can_align(repo_root: &str) -> Result<String> {
    // HEAD 必须附着在分支上：detached 时没有 ref 可移
    let (code, out) = run_git_code(repo_root, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    let branch = out.trim().to_string();
    if code != 0 || branch.is_empty() {
        return Err(GitError::new(
            "svn_eol_migrate_head_detached",
            "HEAD 没有附着在分支上（detached HEAD），迁移需要把工作分支一起搬到\
             新基线上，没有分支可搬。请先 checkout 回你的工作分支再试。",
        ));
    }
    if branch == BASELINE_BRANCH {
        return Err(GitError::new(
            "svn_eol_migrate_on_baseline",
            format!(
                "当前在基线分支 `{BASELINE_BRANCH}` 上。请先 checkout 回你的工作分支再迁移\
                 ——基线分支由本应用维护，不该在它上面开发。"
            ),
        ));
    }

    let head = run_git(repo_root, &["rev-parse", "HEAD"])?
        .trim()
        .to_string();
    let base = run_git(
        repo_root,
        &["rev-parse", &format!("refs/heads/{BASELINE_BRANCH}")],
    )?
    .trim()
    .to_string();
    if head != base {
        // 两种都不能迁移，但成因完全不同，消息必须分开说——否则用户按着错的
        // 提示去找不存在的「本地提交」。
        //
        // `behind` ≠ 0：工作分支落后于基线。这是 Phase 1 的**合法常态**，
        // spec §16 明写「重建基线的代价是工作分支不会自动跟进」。
        let ahead = rev_count(repo_root, &format!("{base}..HEAD"))?;
        let behind = rev_count(repo_root, &format!("HEAD..{base}"))?;
        let why = if ahead > 0 {
            format!("分支 `{branch}` 上有 {ahead} 笔本地提交还没进基线")
        } else {
            format!(
                "分支 `{branch}` 落后基线 {behind} 笔提交——基线被单独重建过，\
                 而工作分支还没跟上（这是正常的，重建基线本来就不推进工作分支）"
            )
        };
        return Err(GitError::new(
            "svn_eol_migrate_branch_not_at_baseline",
            format!(
                "{why}，本期无法迁移。\n\n\
                 工作分支上那些 commit 里记的内容是旧的行尾形状，光移动分支指针\
                 修不了它们；而要修就得逐个文件改写你已有提交的内容，判断目标行尾\
                 形态只能靠猜，猜错就是把你的历史改坏。\n\n\
                 「把一个分支重放到新基线上」是后续 sync_in 的职责，那里有完整的\
                 冲突解决流程。在那之前，这个仓库继续按现在的方式使用即可——\
                 不迁移不会让情况变得更糟。"
            ),
        ));
    }

    // 索引里不能有暂存的改动：对齐要 `read-tree` 覆盖索引，有暂存就会丢掉
    let (code, _) = run_git_code(repo_root, &["diff-index", "--cached", "--quiet", &base])?;
    if code != 0 {
        return Err(GitError::new(
            "svn_eol_migrate_index_dirty",
            "暂存区里有改动。迁移要重写索引，会把它们冲掉。\
             请先提交或取消暂存（`git restore --staged`）再试。\
             工作目录里未暂存的改动不受影响，不用管。",
        ));
    }
    Ok(branch)
}

/// 把工作分支与真实索引一起搬到新基线上。
///
/// 前提由 [`check_can_align`] 保证：分支 tip == 旧基线、索引 == 旧基线树。
/// 因此这里既不会丢提交，也不会丢暂存内容；磁盘全程不碰（`read-tree` **不带
/// `-u`**，与 `build_repo` 里那句同样的理由）。
///
/// # 为什么先 `read-tree` 后 `update-ref`
///
/// 2026-09-25 PR #45 review。原先是反的，于是 `read-tree` 失败时分支已经移走了，
/// 而失败路径只退得回基线——留下的状态**比迁移没成糟得多**：
///
/// ```text
/// git status                          →  M <每个文本文件>   ← 用户从没暂存过
/// git rev-list --count svn/base..HEAD →  1                  ← 凭空多一笔提交
/// ```
///
/// 那个 `1` 会让下一次迁移撞进 [`check_can_align`] 的「分支上有本地提交」分支被
/// 永久拒绝，仓库从此在界面里迁不动，只能手工 `git update-ref` 救。
///
/// 换成现在的顺序之后：`read-tree` 是更容易失败的一步（`.git/index.lock` 随便
/// 一个 git 进程都会造出来），而它失败时**一个 ref 都还没动**，天然全或全无；
/// 后面的 `update-ref` 自带旧值守卫、本身原子，万一失败就把索引 `read-tree`
/// 回旧基线——每一步之前的状态都是可恢复的。
fn align_branch(repo_root: &str, branch: &str, report: &RebuildReport) -> Result<()> {
    // 对齐真实索引。**这一步是 compare-and-swap，不是「先查再写」。**
    //
    // `check_can_align` 那次检查发生在 `rebuild_baseline` 之前，而重建要跑完整的
    // SVN 往返（含网络）——这中间用户或别的 git 工具 `git add` 进来的东西，
    // 如果只是「再查一次然后 read-tree」，仍然会在那两个 git 进程之间的缝里被
    // 静默冲掉（磁盘内容还在，但暂存状态没了）。`swap_index_to_tree` 全程持有
    // git 自己的 `.git/index.lock`，校验与换上之间别的 git 进程进不来。
    //
    // 换上去的索引由 `read-tree`（**不带 `-u`**）在独立的临时索引里生成：
    // 绝不能用基线内容去覆盖磁盘，那会抹掉用户未提交的 SVN 改动
    //（`build_repo` 里记过同一条理由）。
    swap_index_to_tree(repo_root, &report.old_baseline, &report.new_baseline).map_err(|e| {
        if e.code == "svn_index_moved" {
            GitError::new(
                "svn_eol_migrate_index_changed",
                "迁移过程中暂存区发生了变化（有别的 git 操作在同时进行？）。\
                 对齐索引会把这些暂存内容冲掉，所以这次迁移已中止，\
                 仓库回到了迁移前的样子。\
                 请先提交或取消暂存（`git restore --staged`）再重试。",
            )
        } else {
            e
        }
    })?;

    // 带旧值守卫：这中间若有外部把分支挪走了，宁可失败也不覆盖
    if let Err(e) = run_git(
        repo_root,
        &[
            "update-ref",
            &format!("refs/heads/{branch}"),
            &report.new_baseline,
            &report.old_baseline,
        ],
    ) {
        // 索引已经换成新基线树了，退回去——否则 `git status` 会报一堆用户从没
        // 暂存过的改动。同样走 CAS：这中间若有别人动过索引，宁可不动也不覆盖。
        return Err(
            match swap_index_to_tree(repo_root, &report.new_baseline, &report.old_baseline) {
                Ok(_) => e,
                Err(re) => GitError::new(
                    &e.code,
                    format!(
                        "{}\n\n另外：把索引退回旧基线也失败了（{}）。\
                     `git status` 现在会显示一批你从没暂存过的改动，\
                     请手工执行 `git read-tree {}` 复位，再执行一次 \
                     `git update-index -q --refresh`（不刷新的话之后每次刷新状态都要\
                     把所有文件重新哈希一遍）。",
                        e.message, re.message, report.old_baseline
                    ),
                ),
            },
        );
    }
    // 分支与索引都到位之后才回填 stat：行尾迁移改写了全部 blob，这是一次全量哈希，
    // 夹在换索引与 update-ref 之间会撑开「索引已换、分支未动」的窗口
    refresh_index_stat(repo_root);
    Ok(())
}

/// 重建基线 R1–R5（spec §16 Phase 1）。
///
/// ```text
/// R1  校验：没有 `~`、冲突、写锁、未完成的 update（计划 Task 5 起不再要求单值）
///     纳入集合预检（只读，git add 之前；与初始化同一道）
/// R2  临时索引录 tree，全程不碰真实 index、不碰 HEAD；按文件算映射
/// R3b 分组体检（§6.8、分析 §6.4）                     ← 有差异 / 漏收就中止，指针还没动
/// R3c 复查映射没变
/// R3  git commit-tree TREE -p svn/base …            → NEWBASE
/// R4  git update-ref refs/heads/svn/base NEWBASE     ← 只动指针
/// R5  删掉临时索引文件                                 ← TempIndex 的 Drop
/// ```
///
/// # ⚠️ 绝对不能先 `git checkout svn/base`
///
/// spec §16 专门写了一段。§9.4 的恢复流程确实先 checkout 旧基线，但它后面**紧跟着
/// `svn revert`**，由 revert 把服务器内容重新铺回磁盘。这里**没有 revert**
/// （前提就是工作副本干净），先 checkout 会把磁盘**换回旧基线内容**，
/// 随后录下来的就是旧内容却标着新 revision ——**正好造出这一节要防的那种撒谎基线**。
///
/// 全程不动 HEAD 还有两个附带好处：工作分支上有未提交改动也不受影响，
/// 也不存在「流程结束忘了切回原分支」。
///
/// # R2 从**空索引**起步，不是从 HEAD 树
///
/// spec §6.3.1 把「初始化 / Phase 1 R2」列为从空索引起步的两个入口，这里照办。
/// 重建要录的是「磁盘上现在的 W-file」；从旧基线树或 HEAD 树起步会把那棵树里
/// 已经不在磁盘上的文件一起带进来——而甩掉它们正是重建的目的之一
/// （服务器删过文件的场景，spec §9.4.1）。
pub fn rebuild_baseline(repo_root: &str) -> Result<RebuildReport> {
    if detect_repo_kind(repo_root) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库，没有基线可重建。",
        ));
    }
    let old_baseline = read_baseline_oid(repo_root)?;
    rebuild_from(repo_root, Some(old_baseline))
}

/// 界面上「重建基线」的入口：基线在时同 [`rebuild_baseline`]；**`svn/base` 不存在**时从零录一条
/// （第 70 条）。
///
/// # 为什么要有这条路
///
/// 基线被删掉之后，原来在应用里没有出路：重建要先读旧基线，读不到就报错；把备份分支改名回
/// `svn/base` 又被护栏拒绝（别的分支不许冒充基线）。从零录走的是与重建完全相同的预检和体检，
/// 只是没有旧指针可比，所以它是唯一一条经过服务器核对的恢复路径。
///
/// # 为什么是安全的
///
/// - 只认「ref 不存在」：`read_baseline` 把 ref 损坏报成错误，不会把一段真实历史当成没有而覆盖
/// - 发布以「ref 现在不该存在」为比较条件（`publish_baseline(.., None)` 即 `update-ref` 带零 OID），
///   检查之后有人建了 `svn/base` 的话发布失败，不会覆盖
/// - 父提交取 HEAD 历史里最近的一条、同一个 SVN 仓库的基线 commit：工作分支与新基线仍有共同
///   祖先，后面的「更新」变基才有落脚点。找不到就拒绝，**不录根 commit**（见 [`last_baseline_in_head`]）
///
/// 只给命令层用。`migrate_eol` 与 `sync_in` 照旧调 [`rebuild_baseline`]：它们依赖旧基线。
pub fn rebuild_or_recover_baseline(repo_root: &str) -> Result<RebuildReport> {
    if detect_repo_kind(repo_root) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库，没有基线可重建。",
        ));
    }
    match crate::engine::svn_baseline::read_baseline(repo_root)? {
        Some(old) => rebuild_from(repo_root, Some(old)),
        None => rebuild_from(repo_root, None),
    }
}

/// HEAD 历史里最近的一条、**来自同一个 SVN 仓库**的基线 commit，作为从零重建时的父提交。
///
/// 找不到就**拒绝**，不退回成没有父提交的根 commit（PR 115 review）：根基线发布之后，以后每次
/// 重建都以它为父，工作分支与基线永远没有共同祖先，跟进报 `svn_follow_branch_unrelated`，
/// 而删除、改名基线又被护栏拒绝，用户在应用里就再也没有出路了。
///
/// - `--topo-order`：按提交时间排的话，落后分支上更早的基线可能排在前面
/// - 核对 `repos_root` 与 `uuid`：工作分支历史里可能混着别的 SVN 库导入的 git-svn commit
/// - `rev-list` 本身失败照样报错，不降级成「没有」（AGENTS.md：探测失败不得当成空集）
fn last_baseline_in_head(repo_root: &str, recorded: &BaseMap) -> Result<String> {
    // 两个 --grep 是「或」。只看最近 200 条候选：恢复是罕见操作，但不该在大历史上扫到底
    let out = run_git(
        repo_root,
        &[
            "rev-list",
            "--topo-order",
            "--max-count=200",
            "--grep=Svn-Base-",
            "--grep=git-svn-id",
            "HEAD",
        ],
    )
    .map_err(|e| {
        GitError::new(
            "svn_baseline_recover",
            format!(
                "基线分支不存在，想从当前分支的历史里找回上一条基线，但读不出历史：{}。\
                 请先切到工作分支再重建。",
                e.message.trim()
            ),
        )
    })?;
    // 提交说明里碰巧提到这几个字的普通 commit 解析不出记账，跳过
    out.lines()
        .map(str::trim)
        .filter(|oid| !oid.is_empty())
        .find(|oid| {
            read_base_map(repo_root, oid)
                .is_ok_and(|m| m.repos_root == recorded.repos_root && m.uuid == recorded.uuid)
        })
        .map(str::to_string)
        .ok_or_else(|| {
            GitError::new(
                "svn_baseline_recover",
                format!(
                    "基线分支 `{BASELINE_BRANCH}` 不存在，而当前分支最近 200 条历史里也没有来自这个 \
                     SVN 仓库的基线 commit，没法把新基线接回去。凭空录一条的话，你的分支和基线\
                     就再也没有共同祖先，之后的跟进、更新都做不了。\
                     请先切到基于原来基线的工作分支，再重建基线。"
                ),
            )
        })
}

/// 重建的主体。`old_baseline` 为 `None` 表示基线丢失、从零录（见 [`rebuild_or_recover_baseline`]）。
fn rebuild_from(repo_root: &str, old_baseline: Option<String>) -> Result<RebuildReport> {
    let cfg = crate::engine::svn_config::read_config(repo_root)?;

    // R1：P1/P3/P4 加上冲突与写锁（它们在重建时同样必须成立——工作副本半路挂着没跑完的
    // update，录出来就是一棵残缺的树）。**不再要求单值**（计划 Task 5）：只提交、不更新是
    // 用户每天的常态，映射按文件记各自的 revision（分析 §6.3）。
    let pre = run_preflight_with(repo_root, &cfg.whitelist, true)?;
    let svn_url = working_copy_url(repo_root)?;

    // 重建不报耗时：计时只为初始化向导服务，这里给一个用完即弃的计时器。
    let mut clock = PhaseClock::new("重建基线");

    // 与初始化同一道只读预检：重建同样要跑完整的 `git add`，大工程上被 `.gitignore`
    // 挡掉的文件要等那之后才报（第二轮 review）。
    dry_run_before_add(repo_root, &cfg, &pre, &mut clock)?;

    // R2–R3c：**从空索引起步**。R3b 的体检在 R4 之前，判据是各组 `D \ S == ∅`——磁盘与
    // 服务器的每一处差异都必须被一条已知的本地修改或一条确认过的删除解释。指针还没动，
    // 中止的代价为零。
    let idx = TempIndex::empty(repo_root)?;
    let rec = record_mixed_with(
        repo_root,
        &cfg,
        &pre,
        &idx,
        &svn_url,
        &mut clock,
        "基线指针没有改动。",
        // 重建就是为了不信以前录下的东西，一个 blob 都不沿用
        RecordMode::Standalone,
    )?;

    // R3 + R4：建 commit 并以旧 OID 作比较条件更新指针。父提交仍是旧基线；
    // 基线丢失时父提交是 HEAD 历史里最近的基线，比较条件是「ref 不存在」
    let parent = match &old_baseline {
        Some(old) => old.clone(),
        None => last_baseline_in_head(repo_root, &rec.map)?,
    };
    let new_baseline = publish_baseline(
        repo_root,
        &rec.tree,
        Some(&parent),
        &rec.map,
        old_baseline.as_deref(),
    )?;

    // R5 由 `idx` 的 Drop 负责。
    Ok(RebuildReport {
        node_rev: rec.map.floor,
        // 空串 = 基线丢失后从零录的，没有旧基线（第 70 条）
        old_baseline: old_baseline.unwrap_or_default(),
        new_baseline,
        health: rec.health,
        base: BaseMapSummary::of(&rec.map),
    })
}

/// 体检当前基线——**rev 取自基线自己的 trailer**，不是 `nodeRevs`。
///
/// 这是 spec §6.8.5 那张表里「用户手动点体检」那一行，也是**唯一一个
/// `Health::Lying` 真正可达的入口**：
///
/// `init_hybrid` 与 `rebuild_baseline` 的 rev 都取自 `nodeRevs`，而 P1–P3 已经
///保证了工作副本与那个 revision 一致，于是体检在那两处结构上必然通过。
/// 这里读的是基线**自称**的 revision——它可能早就过时了（有人在项目根跑了递归
/// update 把 external 退回 peg、恢复流程没走完、或者基线本来就录错了），
/// 这正是 §6.8.1 说的「让基线可被服务器证伪」。
///
/// # 工作副本有改动时也能用
///
/// `check_baseline` 比的是「磁盘 vs 服务器」，而这里要回答的是「基线 vs 服务器」。用户就在
/// `work` 分支上改代码，那正是他会点这个按钮的时候；不处理的话，一个再普通不过的未提交改动
/// 会被报成 `Lying`，用户会照着引导去重建、把一份好基线换掉。
///
/// 早先的做法是「磁盘与基线树逐字节相同才下结论，否则 `NotChecked`」，结果按钮几乎永远只回答
/// 「没法下结论」。现在按 §6.8.7：SVN 说改过的文件（`S`）从判据里豁免，并在 `unverified` 里
/// 如实报出去；基线树与磁盘树之间解释不了的差异另算一份证据（见函数体里的注释）。
///
/// 录磁盘树复用 `rebuild_baseline` 那套临时索引，全程不碰真实 index、HEAD 和磁盘。
pub fn check_current_baseline(repo_root: &str) -> Result<Health> {
    if detect_repo_kind(repo_root) != RepoKind::SvnHybrid {
        return Err(GitError::new(
            "svn_not_hybrid",
            "这个目录不是已初始化的混合仓库，没有基线可体检。",
        ));
    }
    let cfg = crate::engine::svn_config::read_config(repo_root)?;
    // 记账与树取自同一个 OID：分两次按 ref 名读，中间基线被移动就会拿一棵树配另一份记账。
    // 读不出记账即「不是 baseline」（spec §6.4.1，不猜、不部分接受），`read_base_map` 报
    // `svn_baseline_no_trailer`。混合基线（计划 Task 5）也读得出
    let oid = read_baseline_oid(repo_root)?;
    let map = read_base_map(repo_root, &oid)?;

    // 前提校验：磁盘上的 W-file 录成树，必须与基线树逐字节相同。
    // 用 `%T` 而不是 `<ref>^{tree}`——后者在若干 Windows shell 里要转义，
    // 而 `run_git` 是直接 spawn 进程、不过 shell，两种写法这里都能用，
    // 但 `%T` 不带任何需要转义的字符，少一处将来会被改错的地方。
    let baseline_tree = run_git(repo_root, &["log", "-1", "--format=%T", &oid])?
        .trim()
        .to_string();
    // 这里曾经有一道门槛：「磁盘内容必须与基线树逐字节相同，否则不下结论」。
    //
    // **那道门槛和 §16.1 里那条「工作副本必须干净」是同一个病**：程序员的工作区
    // 99% 的时间都是脏的，于是这颗「体检基线」按钮永远只会回答「没法下结论」。
    // 换成 §6.8.7 的判据之后它重新变得可用，而且比原来**更强**——原来「基线树
    // 与磁盘不一致」一律落 NotChecked，现在解释不了的那些会被算成证据。
    //
    // 现在的 `S` 取「此刻 svn 说哪些 W-file 是脏的」。它成立的理由：基线树若录得
    // 正确就等于服务器 rN，而 `D \ S == ∅` 给出「磁盘在 S 之外等于服务器」，
    // 两者合起来即「基线树在 S 之外等于服务器」。
    //
    // ⚠️ **代价要说清楚：`S` 里的那些文件，这条检查什么也证明不了。** 它比的是
    // 磁盘与服务器，而那些路径上的磁盘内容本来就是用户改过的。工作副本干净时
    // `S = ∅`，覆盖面才是完整的（spec §6.8.7）。
    let scope = WScope::for_repo(repo_root, &cfg)?;
    let wcs = crate::engine::svn_wc::enumerate_wcs(repo_root, &cfg.whitelist)?;
    let targets = check_targets(scope.roots(), &wcs);
    let dirty = read_dirty(repo_root, &targets)?;
    let fixes = classify(&dirty)?;
    let explained = explained_paths(&fixes, &scope)?;

    // 基线树与磁盘树的差异里，**解释不了**的那些是独立的一份证据：它直接说明
    // 基线树本身就不对（老版本录错了、有人手工在 svn/base 上提交过），而拿磁盘
    // 去比服务器的那条路径看不见这种错误。
    //
    // 磁盘树沿用上一次体检自己录出的索引，不再每次全量哈希（第 103 号 issue）。它不借基线树
    // 也不借真实索引起步，录出的树与从空索引录的相同，理由见 `svn_check_index`。已在基线里、
    // 被后来的 .gitignore 挡住的文件照样补回来，否则它们会被当成「基线树 ≠ 磁盘树」报成撒谎（设计 §4）
    let nested = NestedGit::from_dirty(repo_root, &dirty);
    let disk_tree =
        crate::engine::svn_check_index::record_disk_tree(repo_root, &scope, &nested)?.tree;
    let tree_evidence: Vec<String> = run_git(
        repo_root,
        &[
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            &baseline_tree,
            &disk_tree,
        ],
    )?
    .split('\0')
    .filter(|s| !s.is_empty())
    .filter(|p| !explained.contains(*p))
    .map(str::to_string)
    .collect();

    // 按映射分组体检（分析 §6.4）：单值映射发的命令与改造前逐字相同；已有墓碑逐条向服务器核对
    let health = match check_baseline_map(
        repo_root,
        &cfg.svn_url,
        &map,
        &scope,
        &explained,
        // 手动体检：基线是**什么时候、哪个版本**录的都不知道，这条检查覆盖不到
        // `S` 里那些路径，必须如实报出去（2026-09-21 独立 review）。
        ExplainedOrigin::Unknown,
    )? {
        HealthMap::Verified { health, .. } => health,
        // `Unknown` 不产生墓碑、不判漏收，走不到这里；万一走到，按「撒谎」报，不放行
        HealthMap::Excluded { files } | HealthMap::Unconfirmed { files, .. } => {
            Health::Lying { files }
        }
    };

    // 合并两份证据。`NotChecked` 原样透传——那是「没能验证」，不是「验证不通过」，
    // 把它降级成 Lying 会让离线场景寸步难行（spec §6.8.6）。
    //
    // 两份证据都把 `explained` 滤掉了，对那批路径一无所知。第三份证据补的就是它们：
    // 能核对的逐个拿 pristine 比基线树，对不上即撒谎，其余照旧报未覆盖（第 78 号 issue 第 3 条，
    // 见 `svn_dirty_verify`）。只在前两份都通过时做：已经判了撒谎，再多列几个文件不改变结论
    Ok(match health {
        Health::NotChecked { reason } => Health::NotChecked { reason },
        Health::Verified { rev, unverified } if tree_evidence.is_empty() => {
            let checked = crate::engine::svn_dirty_verify::verify_explained(
                repo_root,
                &baseline_tree,
                &map,
                &dirty,
                &fixes,
                &unverified,
                || read_dirty(repo_root, &targets),
            )?;
            if checked.lying.is_empty() {
                Health::Verified {
                    rev,
                    unverified: checked.unverified,
                }
            } else {
                Health::Lying {
                    files: checked.lying,
                }
            }
        }
        Health::Verified { .. } => Health::Lying {
            files: tree_evidence,
        },
        Health::Lying { mut files } => {
            files.extend(tree_evidence);
            files.sort();
            files.dedup();
            Health::Lying { files }
        }
    })
}

/// 当前仓库里被钉死、且与白名单有交集的 external（spec §6.5.3 的常驻说明用它）。
///
/// 不是混合仓库时返回**空列表**而不是报错：调用方是「打开仓库」那条热路径，
/// 普通 git 仓库走到这里是正常的。
pub fn pinned_externals(repo_root: &str) -> Result<Vec<PinnedExternal>> {
    if detect_repo_kind(repo_root) != RepoKind::SvnHybrid {
        return Ok(Vec::new());
    }
    let cfg = crate::engine::svn_config::read_config(repo_root)?;
    detect_pinned(repo_root, &cfg.whitelist)
}

fn read_baseline_oid(repo_root: &str) -> Result<String> {
    let out = run_git(
        repo_root,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{BASELINE_BRANCH}"),
        ],
    )?;
    Ok(out.trim().to_string())
}

/// 删掉本次创建的 `.git`。
///
/// # 为什么这里可以 `remove_dir_all`
///
/// 调用点唯一：[`init_hybrid`] 在 `build_repo` 返回 `Err` 时。而在那之前
/// [`claim_git_dir`] 已经**原子地创建**了这个目录——`create_dir` 成功即证明它
/// 在那一刻不存在、且是我们建的。这比「开头 `detect_repo_kind` 断言过没有 `.git`」
/// 强：后者与 `git init` 之间隔着整个前置校验，那段时间里别人可以插进来建一个
/// （实测会发生，见 [`claim_git_dir`]）。
///
/// 再加两道与那个判定无关的独立守卫，防止将来有人把这个函数接到别处：
/// 目标必须是目录（worktree 里 `.git` 是文件，那种不该出现在这里），
/// 且同级必须有 `.svn`（证明我们确实在一个 SVN 工作副本里，而不是别的什么地方）。
///
/// 删不掉不 panic、也不覆盖原始错误：用户看到的应当是「为什么失败」，
/// 而不是「回退时又失败了」。残留的 `.git` 会被 §6.1 识别成 `SvnSuspicious`
/// 并阻断，不会造成数据损坏。
fn rollback(root: &str) {
    let base = std::path::Path::new(root);
    let git = base.join(".git");
    if !base.join(".svn").is_dir() || !git.is_dir() {
        return;
    }
    let _ = std::fs::remove_dir_all(&git);
}

/// 按请求组装并校验配置。规范化必须在校验之前（与 `read_config` 同序）。
///
/// 第 2 步的 [`init_preflight`] 与建库共用它：两处对白名单 / 扩展名的接受范围必须一致，
/// 否则第 2 步放行的输入会在点「建库」时才被拒。
fn build_config(
    repo_root: &str,
    req_whitelist: &[String],
    extensions: &[String],
    svn_url: &str,
) -> Result<SvnConfig> {
    let mut whitelist = Vec::with_capacity(req_whitelist.len());
    for entry in req_whitelist {
        whitelist.push(normalize_whitelist_entry(entry)?);
    }
    let cfg = SvnConfig {
        version: 1,
        mode: SVN_GIT_MODE.to_string(),
        svn_url: svn_url.to_string(),
        whitelist,
        extensions: extensions.to_vec(),
        baseline_branch: BASELINE_BRANCH.to_string(),
        respect_gitignore: false,
        disabled_gitignores: Vec::new(),
        svn_user: None,
        luajit: None,
    };
    crate::engine::svn_config::validate(&cfg)?;
    // 放在 `git init` 之前：坏扩展名在这里被拒时什么都还没建。`write_config` 里
    // 也查一遍，但那时 `git init` 已经跑过，失败要走回退。
    crate::engine::svn_config::validate_new_extensions(&cfg.extensions)?;
    // ⚠️ 这一条**不能省**。`SvnGitBackend::open` 每次打开混合仓库都会跑它，
    // 而这里是唯一**写入**配置的地方——两边不接上的话，向导能建出一个自己
    // 打不开的仓库：
    //
    //   用户把 `Assets/Scripts/` 写成 `Assets/Scripts`（漏尾斜杠，是很自然的手误），
    //   而该目录下的文件扩展名恰好全在 extensions 里 → 期望集合与候选索引相等 →
    //   纳入集合核对通过 → 初始化成功 → 配置落盘 → 下一次 open_repo 被
    //   `validate_whitelist_against_disk` 拒掉。此刻目录已经是 SvnHybrid，
    //   向导那条分支只认 `svn_not_initialized`，用户在应用内**没有任何出路**。
    //
    // 放在 `git init` 之前，属于「失败无需回退」那一段。
    crate::engine::svn_config::validate_whitelist_against_disk(repo_root, &cfg.whitelist)?;
    Ok(cfg)
}

/// 建库向导第 2 步「检查工作副本」的结果：P1–P4 加上起作用的 `.gitignore`。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitPreflight {
    #[serde(flatten)]
    pub preflight: Preflight,
    /// 起作用的 `.gitignore`（2026-10-28 设计 §3）。空表示没有冲突，向导不显示勾选框。
    pub gitignore_conflicts: Vec<GitignoreConflict>,
}

/// 第 2 步：P1–P4，再查起作用的 `.gitignore`。**什么都不创建**。
///
/// 这一步还没有 `.git`，检测借一个系统临时目录里的探针 git 目录完成（[`ProbeGitDir`]），
/// 写进去的 exclude 与建库时生成的逐字相同——得到的裁决与建库后一致。
pub fn init_preflight(
    repo_root: &str,
    whitelist: &[String],
    extensions: &[String],
) -> Result<InitPreflight> {
    let svn_url = working_copy_url(repo_root)?;
    let cfg = build_config(repo_root, whitelist, extensions, &svn_url)?;
    // 与建库同一套判据：允许混合版本（分析 §10 Q4），冲突与写锁在这一步就拦下
    let preflight = run_preflight_with(repo_root, &cfg.whitelist, true)?;
    let fixes = classify(&preflight.dirty)?;
    let probe = ProbeGitDir::create(repo_root, &cfg.whitelist, &cfg.extensions)?;
    let gitignore_conflicts =
        detect_with_renames(&probe, repo_root, &cfg.whitelist, &cfg.extensions, &fixes)?;
    Ok(InitPreflight {
        preflight,
        gitignore_conflicts,
    })
}

/// 工作副本**根**的 URL。
///
/// 体检的 `--old=<svnUrl>@<rev>` 与 `--new=.` 是一对，所以这里必须是根的 URL，
/// 不是某个白名单目录的（`svn_health::check_baseline` 会自己再核对一次）。
fn working_copy_url(repo_root: &str) -> Result<String> {
    let xml = run_svn(repo_root, &["info", "--xml"])?;
    parse_info(&xml)?
        .into_iter()
        .next()
        .map(|e| e.url)
        .ok_or_else(|| GitError::new("svn_init", "svn info 对工作副本根没有输出"))
}

#[cfg(test)]
mod parallel_tests {
    use super::run_parallel;
    use crate::error::GitError;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn sleep_ms(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    #[test]
    fn results_come_back_in_input_order_even_when_they_finish_out_of_order() {
        let items: Vec<u64> = (0..40).collect();
        // 下标小的睡得久，完成顺序与输入顺序相反
        let got = run_parallel(&items, 6, |i| {
            sleep_ms(40 - i);
            Ok(i * 10)
        })
        .unwrap();
        assert_eq!(got, items.iter().map(|i| i * 10).collect::<Vec<_>>());
    }

    #[test]
    fn the_error_is_the_first_failing_item_in_input_order_like_a_serial_run() {
        // 下标 30 立刻失败，下标 7 晚一点才失败：报的必须是 7，与串行时停下的那一项相同
        let items: Vec<u64> = (0..50).collect();
        for _ in 0..5 {
            let err = run_parallel(&items, 6, |i| match i {
                7 => {
                    sleep_ms(50);
                    Err(GitError::new("seven", "7"))
                }
                30 => Err(GitError::new("thirty", "30")),
                _ => {
                    sleep_ms(5);
                    Ok(*i)
                }
            })
            .unwrap_err();
            assert_eq!(err.code, "seven");
        }
    }

    #[test]
    fn after_a_failure_no_new_items_are_started() {
        let items: Vec<u64> = (0..200).collect();
        let started = AtomicUsize::new(0);
        let err = run_parallel(&items, 4, |i| {
            started.fetch_add(1, Ordering::Relaxed);
            if *i == 0 {
                return Err(GitError::new("first", "0"));
            }
            sleep_ms(20);
            Ok(*i)
        });
        assert_eq!(err.unwrap_err().code, "first");
        assert!(
            started.load(Ordering::Relaxed) < 50,
            "失败之后还在领新任务：开跑了 {} 项",
            started.load(Ordering::Relaxed)
        );
    }

    #[test]
    fn one_worker_and_empty_input_run_serially() {
        let empty: Vec<u64> = Vec::new();
        assert!(run_parallel(&empty, 6, |i| Ok(*i)).unwrap().is_empty());
        let items = vec![1u64, 2, 3];
        assert_eq!(run_parallel(&items, 1, |i| Ok(*i)).unwrap(), items);
        let err = run_parallel(&items, 1, |i| {
            if *i >= 2 {
                Err(GitError::new(&format!("e{i}"), "x"))
            } else {
                Ok(*i)
            }
        })
        .unwrap_err();
        assert_eq!(err.code, "e2");
    }
}
