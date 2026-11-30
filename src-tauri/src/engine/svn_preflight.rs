//! 初始化向导的前置校验（spec §6.5 的 P1–P4）。
//!
//! **动手之前必须先校验工作副本，否则会造出一个虚假基线。** 基线一旦录错，
//! 后面每一次失同步判定、每一次交付清单都建立在它之上，而它本身看起来完全正常。
//!
//! P5（external 有没有被 `-r` 钉死）不在这里：它**不阻断**，只切换到 pinned
//! 模式，属于另一条路径（`engine::svn_externals`）。

use crate::engine::svn_cli::{run_svn, run_svn_targets, with_scan_cache};
use crate::engine::svn_dirty::read_dirty;
use crate::engine::svn_nodes::{read_node_status, NodeStatus};
use crate::engine::svn_wc::{check_single_repository, enumerate_wcs, peg_safe, WcIdentity};
use crate::engine::svn_xml::{parse_node_rev_entries, parse_status_entries, StatusEntry};
use crate::error::{GitError, Result};
use std::collections::{BTreeMap, BTreeSet};

/// 录基线需要、而且只有走完校验才敢用的三个事实。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preflight {
    /// 记账单位 N。**取自 `nodeRevs`，不是 `svn info .` 的 revision。**
    ///
    /// 2026-09-14 实测（spec §6.5.1 的形态）：根留在 r1、`Code` 子树更到 r3 时，
    /// `svn info .` 报 1 而 `nodeRevs` = `{3}`。取成 1 的话，基线 trailer 写着
    /// r1 而工作副本在 r3 ——初始化**完成的那一瞬间**就判失同步。
    pub node_rev: u64,
    /// Repository Root。基线 trailer 的 `<url>` 用它（spec §6.4.1）。
    pub repos_root: String,
    /// 仓库 UUID。trailer 的第三个字段。
    pub uuid: String,
    /// 白名单内所有**非 pristine** 的条目，spec §16 R2a 的输入。
    ///
    /// # 为什么不过 IPC
    ///
    /// `#[serde(skip)]` 是有意的。这份清单在真实工程上可能有几千条（白名单目录
    /// 底下的每一个未版本控制文件都算），而前端一条都不需要——它只关心校验过没过、
    /// 记账单位是几。每次 preflight 都把几千条路径搬过 IPC 是纯粹的浪费。
    ///
    /// 需要给用户看的那一小部分（比如 obstructed 指名了哪几条）走错误信息，
    /// 不走这个字段。
    #[serde(skip)]
    pub dirty: Vec<StatusEntry>,
    /// 允许混合版本时（[`run_preflight_with`] 的 `allow_mixed`）读到的节点状态，录制拿它算映射
    /// （计划 Task 5）。不允许混合时为 `None`：P2 只读 revision，不读这份。
    ///
    /// 不过 IPC，理由同 `dirty`。
    #[serde(skip)]
    pub nodes: Option<Vec<NodeStatus>>,
}

/// 一次跑完 P1–P4；全过则返回录基线需要的三个事实，任一不过返回 `Err`。
///
/// # 执行顺序不是风格问题
///
/// | 次序 | 检查 | 为什么在这个位置 |
/// |---|---|---|
/// | 0 | 白名单非空 | 空白名单会录出一个空基线，而空基线在体检里**看起来是通过的** |
/// | 1 | 枚举工作副本 | 后面三步都要它的结果；也是第一次真正接触 svn |
/// | 2 | P4 同一仓库 | 跨仓库时 `svn commit` 直接拒（E200007），交付永远做不成 |
/// | 3 | P3 没有未完成操作 | 树没更新完时，P1 和 P2 读到的东西本身就不可信 |
/// | 3.5 | 算出检查目标 | 白名单根 + 嵌套 external 根，见 [`check_targets`] |
/// | 4 | P1 清点脏条目，只拦 `~` | obstructed 时后面都不用跑了 |
/// | 5 | P2 nodeRevs 单值 | |
///
/// ⚠️ **P1 先于 P2 这条顺序曾经承载过一个不变量，现在不再承载了。** 旧版 P1 要求
/// 工作副本干净，顺带把「`svn add` 了没提交、带 `revision="-1"` 的节点」挡在 P2
/// 之外；spec §16.1 放松 P1 之后那层保护没了，改由 [`parse_node_revs`] 自己滤掉
/// 负 revision（未提交的节点没有服务器 revision，本就不该进 `nodeRevs`）。
///
/// 记在这里是因为顺序看起来没变、含义却变了：**现在把 P1 和 P2 对调也不会出错**，
/// 但没有理由去调。
///
/// [`parse_node_revs`]: crate::engine::svn_xml::parse_node_revs
pub fn run_preflight(repo_root: &str, whitelist: &[String]) -> Result<Preflight> {
    run_preflight_with(repo_root, whitelist, false)
}

/// 同 [`run_preflight`]；`allow_mixed` 为真时不做 P2（单值要求），改读一次节点状态，
/// 并补上录混合基线所需的 R1 拒绝（分析 §6.3 R1，计划 Task 5）：
///
/// | 拒绝 | 为什么 |
/// |---|---|
/// | SVN 冲突（文本 / 属性 / 树冲突） | 冲突文件按「取回 BASE」录（`svn_dirty::classify`），带冲突标记的磁盘内容会被当成普通本地改动收下，体检照样通过 |
/// | 任一目录 `wc-locked` | svn 操作正在进行或中途被杀（E15），录到的可能是半更新的中间态。P3 只看工作副本根，锁在子目录上时看不到 |
///
/// `~`、未完成的 update（P3）、跨仓库（P4）与单值时相同。
///
/// 初始化（分析 §10 Q4）与重建用 `true`；交付后的 D7 仍用 [`run_preflight`]：D6 刚把白名单
/// 更新到同一个 revision，那里出现混合版本说明出了别的事。
///
/// `node_rev` 此时取所有节点（含目录）revision 的最小值，只给向导展示；真正的 floor 由
/// `svn_nodes::compute_map` 按基线树的文件算。
pub fn run_preflight_with(
    repo_root: &str,
    whitelist: &[String],
    allow_mixed: bool,
) -> Result<Preflight> {
    // 枚举工作副本、清点脏条目、读节点状态发的是同一条全量扫描（`svn_cli::STATUS_SCAN`），在一个
    // 范围里只跑一遍。整次校验是对工作副本的一次只读快照，范围就是这一次调用；调用方已经开了
    // 范围（跟进的准备阶段）时沿用它的
    with_scan_cache(|| preflight_uncached(repo_root, whitelist, allow_mixed))
}

fn preflight_uncached(
    repo_root: &str,
    whitelist: &[String],
    allow_mixed: bool,
) -> Result<Preflight> {
    let roots = whitelist_roots(whitelist);
    if roots.is_empty() {
        return Err(GitError::new(
            "svn_preflight_empty_whitelist",
            "白名单是空的，没有任何文件可以录进基线。\
             空基线在体检里看起来是通过的（没有文件就没有差异），\
             所以这里直接拒绝，而不是录一个空的出去。",
        ));
    }

    let wcs = enumerate_wcs(repo_root, whitelist)?;
    check_single_repository(&wcs)?; // P4
    check_no_operation_in_progress(repo_root, &wcs)?; // P3
    let targets = check_targets(&roots, &wcs);
    let dirty = collect_dirty(repo_root, &targets)?; // P1
                                                     // P3 的全量部分：只看根时漏掉被打断的子目录 update。原来要等后面 `classify` 报
                                                     // `svn_dirty_unknown_item`（「假基线」，2026-11-29 实测），拦是拦住了，用户看不懂该做什么
    if let Some(dir) = incomplete_in_scan(repo_root, &dirty) {
        return Err(operation_in_progress(
            &dir,
            "这个目录处于 incomplete 状态——上一次对它的 svn update 没跑完",
            "先对它跑一次完整的 svn update 把它补齐。\
             ⚠️ 只跑 Cleanup 不够：Cleanup 清掉的是写锁，incomplete 会原样留着",
        ));
    }
    let (node_rev, nodes) = if allow_mixed {
        let nodes = read_node_status(repo_root, whitelist, &wcs)?;
        check_recordable(&dirty, &nodes)?; // R1
        let floor = nodes
            .iter()
            .filter_map(|n| n.node_rev)
            .min()
            .ok_or_else(|| {
                GitError::new(
                    "svn_preflight",
                    "没读到任何 revision——这本该由 parse_node_status 的空集守卫拦下",
                )
            })?;
        (floor, Some(nodes))
    } else {
        (
            check_single_node_rev(repo_root, &roots, &targets, &wcs)?, // P2
            None,
        )
    };

    let first = wcs.first().ok_or_else(|| {
        GitError::new(
            "svn_preflight",
            "白名单非空却没枚举到任何工作副本，这不该发生",
        )
    })?;
    Ok(Preflight {
        node_rev,
        repos_root: first.repos_root.clone(),
        uuid: first.uuid.clone(),
        dirty,
        nodes,
    })
}

/// 录混合基线前的 R1 补充拒绝：SVN 冲突与目录上的写锁。见 [`run_preflight_with`]。
fn check_recordable(dirty: &[StatusEntry], nodes: &[NodeStatus]) -> Result<()> {
    let mut conflicted: BTreeSet<String> = nodes
        .iter()
        .filter(|n| n.item == "conflicted" || n.tree_conflicted)
        .map(|n| n.path.clone())
        .collect();
    // 只有属性冲突时 item 仍是 normal，节点状态里看不出来，要看 `props`
    conflicted.extend(
        dirty
            .iter()
            .filter(|e| e.item == "conflicted" || e.props == "conflicted")
            .map(|e| e.path.replace('\\', "/")),
    );
    if !conflicted.is_empty() {
        let list: Vec<&String> = conflicted.iter().collect();
        return Err(GitError::new(
            "svn_preflight_conflicted",
            format!(
                "白名单内有 {} 处 SVN 冲突还没处理：\n{}\n\
                 冲突的文件磁盘上带着冲突标记，录进基线就等于把冲突当成了服务器内容。\
                 请先在 TortoiseSVN 里解决（Resolve）后再试；已初始化的仓库里，git 不管的文件\
                 （美术、.prefab 等）上的冲突也可以在本应用的「SVN 冲突列表」里解决。",
                list.len(),
                shown_paths(&list)
            ),
        ));
    }
    // 递归锁下每个目录都带 `L`，只列最上层的（2026-11-26 使用报告，同 `svn_sync::topmost_dirs`）
    let locked = crate::engine::svn_sync::topmost_dirs(
        nodes
            .iter()
            .filter(|n| n.wc_locked)
            .map(|n| n.path.clone())
            .collect(),
    );
    if !locked.is_empty() {
        let refs: Vec<&String> = locked.iter().collect();
        return Err(GitError::new(
            "svn_preflight_operation_in_progress",
            format!(
                "下面这些目录上有一把没释放的写锁（svn status 的 `L`）：\n{}\n\
                 TortoiseSVN 或 IDE（Rider、IDEA）的 SVN 操作可能正在进行，\
                 也可能上一次操作中途被杀了（两者分不出来）。\
                 这种状态下录到的可能是一棵半更新的树。等它做完再试；\
                 确认没有 svn 操作在跑的话，先在 TortoiseSVN 里对上面列出的目录跑一次 Cleanup。",
                shown_paths(&refs)
            ),
        ));
    }
    Ok(())
}

/// 路径清单给人看：最多 20 条。
fn shown_paths(paths: &[&String]) -> String {
    let mut s: Vec<String> = paths.iter().take(20).map(|p| format!("  - {p}")).collect();
    if paths.len() > 20 {
        s.push(format!("  ……另有 {} 条未列出", paths.len() - 20));
    }
    s.join("\n")
}

/// 只重读一次 `nodeRevs`，不做别的校验（spec §16 R3c）。
///
/// # 为什么需要单独一个入口
///
/// R2a 读脏清单与 R3b 跑体检之间隔着若干次子进程调用，期间用户可能在外部编辑器
/// 或 TortoiseSVN 里继续动。最危险的一种是**外部 commit**：那会把某个文件的 BASE
/// 推到 N+1，而 `svn cat -r BASE` 取回的就成了 N+1 的内容，trailer 却写着 rN。
///
/// 体检通常已经先一步拦下它（那个文件会进 `D`、不进 `S`），这里是第二道：
/// 纯本地、不走网络，代价近乎为零，而它挡的是一种**静默**的错误。
///
/// 不复用 [`run_preflight`] 是因为那会把 P1/P3/P4 也重跑一遍，失败时报出来的是
/// 「obstructed」或「操作未完成」，而真正发生的事是「录制期间工作副本被改了」——
/// 给错原因比不给更糟。
pub fn read_node_rev(repo_root: &str, whitelist: &[String]) -> Result<u64> {
    let roots = whitelist_roots(whitelist);
    let wcs = enumerate_wcs(repo_root, whitelist)?;
    let targets = check_targets(&roots, &wcs);
    check_single_node_rev(repo_root, &roots, &targets, &wcs)
}

/// 本流程对 svn 发命令时用的 target：白名单根，加上其中的嵌套工作副本根。
///
/// 与 [`read_node_rev`] 同一套（external 里的代码要显式指到，spec §6.5.3 / §6.6.5）。
/// 空白名单直接报错——空 target 会变成「整个工作副本」（spec §12.2）。
pub(crate) fn svn_targets(repo_root: &str, whitelist: &[String]) -> Result<Vec<String>> {
    let roots = whitelist_roots(whitelist);
    if roots.is_empty() {
        return Err(GitError::new(
            "svn_empty_whitelist",
            "白名单是空的，拒绝对整个工作副本发命令。",
        ));
    }
    let wcs = enumerate_wcs(repo_root, whitelist)?;
    Ok(check_targets(&roots, &wcs))
}

/// P1 / P2 的检查目标：白名单根，**外加白名单底下每一条嵌套 external 的根**。
///
/// # 为什么不能只查白名单根
///
/// P4 对**同仓库**的嵌套 external 按设计放行（spec §6.5.5：「同仓库的嵌套 external
/// 不阻断」），于是它是唯一能走完全程的形态。2026-09-15 实测（白名单 `Code/`，
/// `Code/Vendor` 是同仓库 external）：
///
/// | 关卡 | 只查白名单根时的实测结果 |
/// |---|---|
/// | P1 `status --no-ignore --ignore-externals -- Code@` | 只有一条 `item="external"`，里面的 `M` **看不见** |
/// | P2 `status -v --ignore-externals -- Code@` | `{3}`，external 停在 r1 这件事**不在集合里** |
/// | §6.8 体检 `diff --old=URL@3 --new=. -- Code` | `<paths>` 空的，diff **不下沉进 external** |
/// | `git add -- Code` | `Code/Vendor/V.cs` **照收** |
///
/// 四条叠起来：一个未提交、或停在别的 revision 的子树被录进基线、标着根的
/// revision，而体检报 `Verified`。spec §6.5.5 把这块叫「git 管着、SVN 侧却没人盯的
/// 盲区」，§6.6.5 的对策是「在**每个 `wc(P)`** 上各跑一次……取并集」——本函数就是
/// 那个「每个 `wc(P)`」。
///
/// `--ignore-externals` 仍然照加：它负责挡住**更深**一层的嵌套 external，而那一层
/// 由 [`enumerate_wcs`] 递归枚举出来、作为独立 target 各查一次（spec §6.6.5 末尾
/// 那条「在 `wc(P)` 内部用它是对的」）。
pub fn check_targets(roots: &[String], wcs: &[WcIdentity]) -> Vec<String> {
    let mut targets = roots.to_vec();
    for w in wcs {
        // `wc_root` 与 `roots` 都经过同一套归一（正斜杠 + 去尾斜杠），白名单根自己
        // 也在 `wcs` 里，所以这里同时完成「去重」与「只补嵌套 external」两件事。
        if !targets.iter().any(|t| t.eq_ignore_ascii_case(&w.wc_root)) {
            targets.push(w.wc_root.clone());
        }
    }
    targets
}

/// 白名单条目归一成 svn target：正斜杠、去尾斜杠、丢掉空条目。
fn whitelist_roots(whitelist: &[String]) -> Vec<String> {
    whitelist
        .iter()
        .map(|w| w.replace('\\', "/").trim_end_matches('/').to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

/// P3：工作副本上没有没跑完的 svn 操作。
///
/// # 为什么查的是工作副本根，而不是白名单根
///
/// 2026-09-14 实测（Windows 上独占占住一个待更新的文件，让 `svn update` 中途失败）：
///
/// | 状态 | 工作副本根 `--depth=empty` | 白名单根 `Code@` |
/// |---|---|---|
/// | update 半路失败 | `wc-locked="true"` + `item="incomplete"` | 只有 `wc-locked` |
/// | **再跑一次 `svn cleanup`** | **仍是 `item="incomplete"`** | **一条 entry 都没有** |
///
/// 最后一行是最现实的场景：update 失败 → SVN 提示 run cleanup → 用户照做 → 以为
/// 好了。那时 P1 全绿、P2 单值，只有工作副本根还写着 incomplete，意味着有节点没
/// 更新完。只查白名单根的 P3 会在这里放行。
///
/// 所以查两类目标：仓库根自己的工作副本，以及白名单递归覆盖到的每一个工作副本根
/// （白名单落在 external 里时两者不同）。`--depth=empty` 让每次只看一个节点，
/// 在几万文件的工作副本上也是常数开销。
fn check_no_operation_in_progress(repo_root: &str, wcs: &[WcIdentity]) -> Result<()> {
    match find_operation_in_progress(repo_root, wcs)? {
        None => Ok(()),
        Some(InProgress::Locked(target)) => Err(operation_in_progress(
            &target,
            "工作副本上有一把没释放的写锁（svn status 的 `L`）",
            "先在 TortoiseSVN 里对这个目录跑一次 Cleanup",
        )),
        Some(InProgress::Incomplete(target)) => Err(operation_in_progress(
            &target,
            "工作副本处于 incomplete 状态——上一次 svn update 没跑完",
            "先跑一次完整的 svn update 把它补齐。\
             ⚠️ 只跑 Cleanup 不够：Cleanup 清掉的是写锁，incomplete 会原样留着",
        )),
    }
}

/// P3 的全量部分：白名单扫描里第一个停在 incomplete 的目录，正斜杠绝对路径。
///
/// [`find_operation_in_progress`] 只看各工作副本根（`--depth=empty`，常数开销）。只对一个子目录
/// 跑的 update 被打断、又 Clean up 过之后，根是干净的，只有那个子目录还写着 incomplete
/// （2026-11-29 fixture 实测）。全量扫描（`read_dirty`，同一个扫描范围里与 P1 共用）看得见它。
/// 写锁不从这里找：`read_dirty` 把 `normal` 的目录滤掉了，带锁的目录多半就是 `normal`。
pub(crate) fn incomplete_in_scan(repo_root: &str, dirty: &[StatusEntry]) -> Option<String> {
    let root = repo_root.replace('\\', "/");
    let root = root.trim_end_matches('/');
    dirty
        .iter()
        .find(|e| e.item == "incomplete")
        .map(|e| match e.path.as_str() {
            "" | "." => root.to_string(),
            p => format!("{root}/{p}"),
        })
}

/// P3 查到的第一处没跑完的 svn 操作，带着出事的那个目录（正斜杠绝对路径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InProgress {
    /// 有一把没释放的写锁：要 Clean up。
    Locked(String),
    /// 上一次 update 没跑完：要再跑一次完整的 update，Clean up 不够。
    Incomplete(String),
}

/// [`check_no_operation_in_progress`] 的判定本身，不组织报错文案：「更新」的预览要用自己的话说
/// （2026-11-27 事故报告第 ⑤⑨ 条），两处用同一个判定才不会一个放行、一个拦下。
pub(crate) fn find_operation_in_progress(
    repo_root: &str,
    wcs: &[WcIdentity],
) -> Result<Option<InProgress>> {
    let mut targets: Vec<String> = vec![repo_root.replace('\\', "/")];
    for w in wcs {
        if let Some(abs) = &w.wc_root_abspath {
            let norm = abs.replace('\\', "/");
            if !targets.iter().any(|t| t.eq_ignore_ascii_case(&norm)) {
                targets.push(norm);
            }
        }
    }

    for target in &targets {
        let arg = peg_safe(target);
        let xml = run_svn(
            repo_root,
            &[
                "status",
                "--depth=empty",
                "--ignore-externals",
                "--xml",
                "--",
                &arg,
            ],
        )?;
        for e in parse_status_entries(&xml)? {
            if e.wc_locked {
                return Ok(Some(InProgress::Locked(target.clone())));
            }
            if e.item == "incomplete" {
                return Ok(Some(InProgress::Incomplete(target.clone())));
            }
        }
    }
    Ok(None)
}

fn operation_in_progress(target: &str, what: &str, how: &str) -> GitError {
    GitError::new(
        "svn_preflight_operation_in_progress",
        format!(
            "{target}：{what}。\
             这种状态下工作副本里有节点没更新到位，拿它录基线会录出一棵残缺的树，\
             而基线本身看起来完全正常。{how}。"
        ),
    )
}

/// P1：收集白名单内所有**非 pristine** 的条目；只有 `~`（obstructed）阻断。
///
/// 三个参数缺一不可（spec §6.5）：
///
/// ```text
/// svn status --no-ignore --ignore-externals --xml -- <白名单根>
///            ↑ 不带它会漏掉 SVN-ignored 文件，而其中匹配扩展名的那些 git 照收
///                        ↑ 不带它 external 内部的节点会混进来（§6.6.4）
/// ```
///
/// # 为什么不再要求干净
///
/// 初版这里要求「一条脏都不许有」。那条门槛让重建基线在真实开发节奏下**永远
/// 点不动**：git 与 SVN 共用同一个工作目录，`git commit` 之后 `svn status` 仍然
/// 是 `M`，所以只要用户干过活白名单就永远脏，而失同步横幅偏偏一直在推荐它
/// （spec §16.1 有完整的复现记录）。
///
/// 修法是换掉**录制来源**，不是拆掉门槛：脏文件改取 `svn cat -r BASE` 的字节
/// （§16 R2a/R2b）。所以这个函数从「拦住」变成「如实清点」——它的输出是那一步的
/// 输入。放行本身不会让基线变松，真正的把关移到了体检的 `D \ S == ∅`（§6.8.7）。
///
/// # 唯一仍然阻断的是 `~`
///
/// obstructed 意味着 svn 自己都说不清那个位置上是什么（典型形态：一个版本控制下
/// 的文件被换成了同名目录）。取不到可信的 BASE 内容，就录不出「服务器在 rN 的
/// 样子」。**不自动修复**——revert 和删目录都是破坏性的，只拦住并引导去
/// TortoiseSVN 自己处理（对齐 spec §8.1 #2）。
///
/// # 清点故意不按扩展名过滤
///
/// 这一层是 `svn status` 的如实转述。按扩展名筛选是下游的事（R2a 只改写 W-file，
/// 纳入集合核对另有判据）。这一层多报的代价是零——下游会忽略它；少报的代价是
/// 漏掉一个该从基线里剔除的文件，而那种错误**看不见**。
///
/// `targets` 来自 [`check_targets`]：白名单根**加上**嵌套 external 的根。只传白名单
/// 根的话，嵌套 external 里的改动在这条命令下只显示成一条 `item="external"`，
/// 而下面正好把它跳过——等于完全没查。
fn collect_dirty(repo_root: &str, targets: &[String]) -> Result<Vec<StatusEntry>> {
    // 读取本身下沉到了 `svn_dirty::read_dirty`——服务器侧核对要用同一份清单，
    // 而它**不能**因为一处 obstructed 就让仓库打不开。所以「读」和「判」分开，
    // 阻断判定留在这里。
    //
    // 单独记一条：跟进里的扫描已在准备阶段做过（缓存命中），这里剩下的是解析那份大输出。2026-11-30
    // 现场前置校验里有约 1 秒没有打点（计划 2026-11-30-follow-record-speedup.md Task 1.1）
    let started = crate::engine::perf::enabled().then(crate::engine::perf::now_ms);
    let read = read_dirty(repo_root, targets);
    if let Some(ts) = started {
        let mut rec = crate::engine::perf::Record::rust("inproc", "preflight collect dirty");
        rec.ts = ts;
        rec.dur = crate::engine::perf::now_ms() - ts;
        rec.ok = read.is_ok();
        rec.meta.insert("targets".into(), targets.len().into());
        if let Ok(d) = &read {
            rec.meta.insert("entries".into(), d.len().into());
        }
        crate::engine::perf::record(&rec);
    }
    let dirty = read?;
    let mut obstructed: Vec<String> = dirty
        .iter()
        .filter(|e| e.item == "obstructed")
        .map(|e| e.path.clone())
        .collect();

    if !obstructed.is_empty() {
        obstructed.sort();
        let shown: Vec<&String> = obstructed.iter().take(20).collect();
        let more = if obstructed.len() > shown.len() {
            format!("\n……另有 {} 条未列出", obstructed.len() - shown.len())
        } else {
            String::new()
        };
        return Err(GitError::new(
            "svn_preflight_obstructed",
            format!(
                "白名单内有 {} 处 obstructed（svn status 的 `~`）：\n{}{}\n\
                 这种位置上 svn 自己都说不清是什么（典型情况：一个受版本控制的文件\
                 被换成了同名目录），取不到它在服务器上的内容，也就录不出基线。\n\
                 本应用不会替你动这些路径（删目录、revert 都是破坏性操作），\
                 请先在 TortoiseSVN 里处理——通常是把多出来的目录挪走、\
                 再对该路径跑一次 Update 或 Revert。\n\
                 ⚠️ 除了 `~`，其余的本地修改（改过、新增、删除、未版本控制）\
                 现在都**不再阻断**建库或重建基线。",
                obstructed.len(),
                shown
                    .iter()
                    .map(|s| format!("  - {s}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                more
            ),
        ));
    }

    Ok(dirty)
}

/// P2：`nodeRevs` 必须是单元素集合 `{N}`。
///
/// 读法按 spec §6.6.2：带 `-v` 和 `--ignore-externals`，取 `<wc-status revision>`。
/// 这两条都由 [`parse_node_revs`] 自己把关，漏了会响亮报错而不是静默算错。
///
/// `targets` 来自 [`check_targets`]，对应 spec §6.6.5 的「在**每个 `wc(P)`** 上各跑
/// 一次……取并集」。被 `-r` 钉住的嵌套 external 正是靠这条并集才现形——它自己那份
/// revision 不会出现在父目录的 status 里。
fn check_single_node_rev(
    repo_root: &str,
    roots: &[String],
    targets: &[String],
    wcs: &[WcIdentity],
) -> Result<u64> {
    let mut entries: Vec<(String, i64)> = Vec::new();
    // 全部 target 一次传（计划 2026-11-09 Task 3）；external 守卫按 `<target>` 块判（实测 M3）
    let args: Vec<String> = targets.iter().map(|t| peg_safe(t)).collect();
    for xml in run_svn_targets(
        repo_root,
        &["status", "-v", "--xml", "--ignore-externals", "--"],
        &args,
    )? {
        entries.extend(parse_node_rev_entries(&xml)?);
    }
    let all: BTreeSet<i64> = entries.iter().map(|(_, r)| *r).collect();

    if all.len() > 1 {
        return Err(mixed_revision_error(
            &entries,
            &all,
            roots,
            touches_external(repo_root, wcs),
        ));
    }

    let rev = all.into_iter().next().ok_or_else(|| {
        GitError::new(
            "svn_preflight",
            "没读到任何 revision——这本该由 parse_node_revs 的空集守卫拦下",
        )
    })?;
    u64::try_from(rev).map_err(|_| {
        // 负数来自 `svn add` 了没提交的节点（`revision="-1"`，2026-09-16 实测）。
        //
        // 旧版靠「P1 先拦住那种节点」来保证这里不会收到负数；spec §16.1 放松 P1
        // 之后那条保证没了，改由 `parse_node_revs` 自己把负数滤掉（它在语义上就
        // 不该进 `nodeRevs`——未提交的节点没有服务器 revision）。所以走到这里说明
        // 过滤被人删了，是实现缺陷，不是用户的工作副本有问题。
        GitError::new(
            "svn_preflight",
            format!(
                "读到一个负的 revision（{rev}）。未提交节点的 revision=\"-1\" \
                 本该在 parse_node_revs 里就被滤掉。"
            ),
        )
    })
}

/// P2 不过时的报错：列出**不在多数 revision 上**的节点，按方向说明成因。
///
/// # 为什么不能只报 revision 集合
///
/// 2026-10-28 用户在初始化时撞上 `{N, N+1}`：之前在 TortoiseSVN 里提交过别的文件、
/// 没 update。只看见两个数字时，用户认不出这是自己刚才那次提交——列出掉队的文件
/// 才对得上号。
///
/// # 多数派与方向
///
/// 「多数」按节点数取，平票取较大的 revision。少数比多数**新**，几乎总是提交过、
/// 没 update（`svn commit` 只推进提交的那几个节点，连父目录都不动）；少数比多数
/// **旧**，是 update 时被跳过或被单独退回。两种成因都按实际出现的方向给，不出现的
/// 那条不说——给一条与现场无关的原因，用户会去查一件没发生过的事。
fn mixed_revision_error(
    entries: &[(String, i64)],
    all: &BTreeSet<i64>,
    roots: &[String],
    in_external: bool,
) -> GitError {
    const SHOWN: usize = 20;

    let list = all
        .iter()
        .map(|r| r.to_string())
        .collect::<Vec<_>>()
        .join(", ");

    let mut counts: BTreeMap<i64, usize> = BTreeMap::new();
    for (_, r) in entries {
        *counts.entry(*r).or_default() += 1;
    }
    // BTreeMap 升序遍历 + max_by_key 取最后一个最大值 ⇒ 平票时取较大的 revision
    let majority = counts
        .iter()
        .max_by_key(|(_, n)| **n)
        .map(|(r, _)| *r)
        .unwrap_or_default();

    let stragglers: Vec<&(String, i64)> = entries.iter().filter(|(_, r)| *r != majority).collect();
    let mut text = format!(
        "白名单内出现了多个 revision：{{{list}}}。大多数文件停在 r{majority}，下面这些不在：\n"
    );
    for (path, rev) in stragglers.iter().take(SHOWN) {
        text.push_str(&format!("  - r{rev}  {path}\n"));
    }
    if stragglers.len() > SHOWN {
        text.push_str(&format!("  ……另有 {} 条未列出\n", stragglers.len() - SHOWN));
    }
    // spec §6.5 给的引导是「先跑一次完整 svn update」，但 §6.6.4 明确指出
    // **白名单落在 external 里时这条引导永远无效**——external 的 revision
    // 来自另一个仓库的序列，本工作副本的 update 动不了它。给错引导比不给更糟：
    // 用户会反复跑 update，反复失败，而错在别处。
    //
    // 按方向给的成因也只在 external 之外给：那里的多值多半来自 `-r` 钉死，
    // 说成「提交过」「update 被跳过」会和紧跟着的「update 解决不了」自相矛盾
    if in_external {
        text.push_str(
            "白名单落在 external 里，**跑 svn update 解决不了**——\
             external 的 revision 来自另一个仓库的序列。\
             需要改 svn:externals 的钉死写法，或把白名单收到单一 revision 的子树内。",
        );
    } else {
        if stragglers.iter().any(|(_, r)| *r > majority) {
            text.push_str(
                "停在更新的 revision 上：多半是在 TortoiseSVN 里提交过、之后没有 update——\
                 svn commit 只把提交的那几个文件推到新 revision，其余文件原地不动。\n",
            );
        }
        if stragglers.iter().any(|(_, r)| *r < majority) {
            text.push_str(
                "停在更旧的 revision 上：多半是 update 时被跳过了（比如文件被 Unity 占着），\
                 或被单独 update 回了旧版本。\n",
            );
        }
        text.push_str(&format!(
            "在 TortoiseSVN 里对工程根目录（或白名单目录）跑一次 Update，\
             把工作副本对齐到同一个 revision，再回来重试。命令行：svn update {}",
            update_command_args(roots)
        ));
    }
    GitError::new("svn_preflight_mixed_revision", text)
}

/// 给用户复制的 `svn update` 参数：带空格的加引号，带 `@` 的补 peg。
///
/// 只服务于展示，不拿去执行——本应用自己调 svn 一律走 `run_svn` + [`peg_safe`]。
fn update_command_args(roots: &[String]) -> String {
    roots
        .iter()
        .map(|r| {
            let r = if r.contains('@') {
                peg_safe(r)
            } else {
                r.clone()
            };
            if r.contains(char::is_whitespace) {
                format!("\"{r}\"")
            } else {
                r
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 白名单是否递归覆盖到了仓库根工作副本之外的工作副本（即落进了 external）。
fn touches_external(repo_root: &str, wcs: &[WcIdentity]) -> bool {
    let root = repo_root.replace('\\', "/");
    wcs.iter().any(|w| {
        w.wc_root_abspath
            .as_ref()
            .map(|a| !a.replace('\\', "/").eq_ignore_ascii_case(&root))
            .unwrap_or(false)
    })
}
