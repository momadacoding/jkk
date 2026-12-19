//! §6.3.1 的**服务器侧**证伪：拿 `svn ls -R` 的清单与磁盘上的 W-file 比。
//!
//! # 它补的是一个四道检查全绿的盲区
//!
//! 2026-09-15 实测，`svn update --set-depth=exclude Code/Deep` 之后：
//!
//! | 检查 | 结果 |
//! |---|---|
//! | P1 白名单内 `svn status` | 零条目 |
//! | P2 `nodeRevs` | 单值 |
//! | P3 工作副本状态 | 干净 |
//! | §6.8 基线体检 | **Verified**（差异只剩 `kind=dir`，被既有过滤剔掉） |
//!
//! 而基线里静默少了服务器上确实存在的 `Code/Deep/D.cs`——**用户以为源码受 git
//! 保护，实际没有**（spec §6.3.1 称之为最危险的一类缺陷）。
//!
//! `svn info` 对父目录照样报 `depth=infinity`，靠读 depth 检测不出来。唯一看得见
//! 它的入口是 `svn ls -R <url>@N`（实测：它仍然列出那棵被排除的子树）。
//!
//! # 这条检查只加提示，不参与任何既有门槛
//!
//! 它走网络、可能慢、可能失败。所以它的结论不进初始化 / 重建 / 交付的任何判定，
//! 只在界面上多挂一条说明。误报的代价止于噪音，漏报的代价与改动前相同。

use crate::engine::svn_basemap::BaseMap;
use crate::engine::svn_cli::{run_svn_targets, run_svn_targets_deadline};
use crate::engine::svn_config::{read_config, SvnConfig};
use crate::engine::svn_dirty::{classify, read_dirty, Fix};
use crate::engine::svn_include_check::{normalize_roots, server_expected_set};
use crate::engine::svn_lock;
use crate::engine::svn_preflight::check_targets;
use crate::engine::svn_scope::WScope;
use crate::engine::svn_wc::{enumerate_wcs, peg_safe, WcIdentity};
use crate::engine::svn_xml::{parse_lists, parse_trimmed_nodes};
use crate::error::{GitError, Result};
use std::collections::{BTreeMap, BTreeSet};

/// 白名单内当前的本地改动分类（spec §16 R2a 的那一份）。
///
/// 与录制路径走的是**同一对函数**（`read_dirty` + `classify`），所以这里算出来的
/// 就是录制时会算出来的那一份，不是另编的一份。两份一旦分叉，这条核对报的
/// 「缺失」就会和基线里的实际内容对不上。
fn dirty_fixes(
    repo_root: &str,
    cfg: &SvnConfig,
    units: &[WcIdentity],
) -> Result<BTreeMap<String, Fix>> {
    let targets = check_targets(&normalize_roots(&cfg.whitelist), units);
    classify(&read_dirty(repo_root, &targets)?)
}

/// svn 的报错里点到了哪些单位，按单位顺序拼成一句；一个都认不出时返回 `None`。
///
/// 一次列全部单位之后，失败理由不能再像逐个列时那样自带单位名（独立 review 第 5 条）。
/// svn 对列不出的 target 报 `W160013: Path '/Tools' not found`（实测 M10），路径相对仓库根，
/// 拿每个单位的 URL 去掉 `<repository><root>` 之后的那段去认。
fn failing_units(units: &[WcIdentity], stderr: &str) -> Option<String> {
    let hit: Vec<&str> = units
        .iter()
        .filter(|u| {
            let url = u.url.trim_end_matches('/');
            let root = u.repos_root.trim_end_matches('/');
            match url.get(..root.len()) {
                Some(p) if p.eq_ignore_ascii_case(root) => {
                    let rel = &url[root.len()..];
                    !rel.is_empty() && stderr.contains(&format!("'{rel}'"))
                }
                _ => false,
            }
        })
        .map(|u| u.wc_root.as_str())
        .collect();
    (!hit.is_empty()).then(|| hit.join("、"))
}

/// 列出来给用户看的上限。再多就只报个数——几千行的清单没人看，还会把界面撑爆。
const MAX_LISTED: usize = 20;

/// 服务器侧核对的三种结论。形状与 [`crate::engine::svn_health::Health`] 对齐。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ServerAudit {
    /// 服务器上白名单内的代码文件，磁盘上一个不少。
    Matched,
    /// 服务器上有、磁盘上没有——git 没有在保护它们。
    Missing {
        /// 最多 [`MAX_LISTED`] 条，仓库内相对路径、正斜杠。
        files: Vec<String>,
        /// 实际漏掉的总数，可能大于 `files.len()`。
        total: usize,
    },
    /// 没验成（断网 / URL 不可达 / revision 不存在）。**不是「没漏收」。**
    NotChecked { reason: String },
}

/// 用**当前基线的记账**跑一次服务器侧核对：floor 的清单，剔除墓碑路径。
///
/// 基线还没建起来（或记账读不出来）时返回 `NotChecked` 而不是 `Err`：
/// 调用方是「打开仓库」那条热路径，没有基线是一个正常状态。
///
/// # 同步进行中不读 wc.db（2026-11-27 事故报告第 ① 条）
///
/// 这是后台定时核对的入口：读工作副本的几段（判定、枚举、`svn status`、`svn info`）都登记成
/// 后台读（`svn_lock::background_read`），同步进行中报 `sync_in_progress`，同步拿锁后等登记过的
/// 读做完。联网的 `svn ls -R` 那段**不登记**：它不读 wc.db，却可能跑很久，登记着会让「更新」
/// 干等。所以 `svn ls` 回来后重新登记一次：这期间开始、还在跑的同步报 `sync_in_progress`；开始又
/// 结束了的，前后两次的同步代数对不上，报 `svn_audit_superseded`。前端两种都当后台核对失败处理。
pub fn audit_server_set_at_baseline(repo_root: &str) -> Result<ServerAudit> {
    let read = svn_lock::background_read(repo_root)?;
    match crate::engine::svn_sync::read_baseline_map(repo_root) {
        Ok(map) => {
            let gone: BTreeSet<String> = map.gone.keys().cloned().collect();
            let pending = removed_since_baseline(repo_root);
            audit_inner(
                repo_root,
                map.floor,
                &gone,
                &pending,
                Some(read),
                SERVER_LIST_TIMEOUT,
            )
        }
        Err(e) => Ok(ServerAudit::NotChecked {
            reason: format!("读不到基线 revision，没法核对服务器内容：{}", e.message),
        }),
    }
}

/// 失同步判定里「工作副本里已没有」的基线文件（2026-11-11 使用报告第 3 节）。
///
/// update 删掉同事在 SVN 上删的文件之后、点「跟进」之前，floor 还是旧的，那个版本的服务器
/// 清单里有它们，墓碑要到跟进录制时才记，于是被报成漏收。这一批交给跟进录制去向服务器确认
/// （不存在记墓碑、仍存在判 `Excluded`、确认不了拒绝录制），这里先不报。
///
/// 被 `--set-depth=exclude` 掉、或被 `--set-depth=empty / files / immediates` 裁掉的文件在判定里
/// 也是「消失」（E17；独立 review M2），候选里一定混着它们，剔除前必须再减掉这些子树下面的
/// （见 [`trimmed_roots`]、[`audit_inner`]）。判定读不出来时不剔，与改动前相同。
fn removed_since_baseline(repo_root: &str) -> BTreeSet<String> {
    match crate::engine::svn_sync::check_sync(repo_root) {
        Ok(st) => match st.verdict {
            crate::engine::svn_sync::SyncVerdict::ExternallyAdvanced { removed, .. } => {
                removed.into_iter().collect()
            }
            _ => BTreeSet::new(),
        },
        Err(e) => {
            log::warn!(
                "读不出失同步判定，服务器侧核对不剔除已消失的文件：{}",
                e.message
            );
            BTreeSet::new()
        }
    }
}

/// 本地被裁掉的子树的根（仓库相对）：exclude 掉的节点与 depth 不是 infinity 的目录。每个单元
/// `svn info -R --xml` 一次，所有单元一条命令（同 `svn_health::excluded_nodes`），纯本地读。
fn trimmed_roots(repo_root: &str, units: &[WcIdentity]) -> Result<BTreeSet<String>> {
    let args: Vec<String> = units.iter().map(|u| peg_safe(&u.wc_root)).collect();
    let mut out = BTreeSet::new();
    for xml in run_svn_targets(repo_root, &["info", "-R", "--xml", "--"], &args)? {
        out.extend(parse_trimmed_nodes(&xml)?);
    }
    Ok(out)
}

/// `pending` 里不在任何被裁掉的子树（`trimmed`，仓库相对）之下的。按不区分大小写比：Windows
/// 上两边的大小写可能不一致，比宽了只是多报，比窄了会藏掉真正的漏收。
fn outside_excluded(pending: &BTreeSet<String>, trimmed: &BTreeSet<String>) -> BTreeSet<String> {
    let ex: Vec<String> = trimmed
        .iter()
        .map(|p| p.trim_end_matches('/').to_lowercase())
        .collect();
    pending
        .iter()
        .filter(|f| {
            let f = f.to_lowercase();
            !ex.iter().any(|p| {
                f == *p || (f.starts_with(p.as_str()) && f.as_bytes().get(p.len()) == Some(&b'/'))
            })
        })
        .cloned()
        .collect()
}

/// 按映射核对（计划 Task 4）：列 floor 上的服务器清单，墓碑路径不算缺失。
///
/// # 为什么是 floor、为什么要剔墓碑
///
/// - 基线树里单列在更新 revision 的文件，floor 上要么也有（之后才改过），要么没有
///   （之后才加进来）；这条检查只报「服务器有、本地没有」，后者不会误报
/// - 已提交删除的文件 floor 上还在、本地已没有，正是墓碑记着的那批。不剔掉就会被报成
///   「服务器上有代码文件不在本地」，指控方向完全反了（分析 §6.4 末条）
pub fn audit_server_set_map(repo_root: &str, map: &BaseMap) -> Result<ServerAudit> {
    let gone: BTreeSet<String> = map.gone.keys().cloned().collect();
    audit_inner(
        repo_root,
        map.floor,
        &gone,
        &BTreeSet::new(),
        None,
        SERVER_LIST_TIMEOUT,
    )
}

/// 拿服务器在 `rev` 上的文件清单与磁盘上的 W-file 比一次。
///
/// # ⚠️ 必须走退出码非零即 `Err` 的封装（现在是 `run_svn_targets_deadline`）
///
/// 实测 P1：`svn ls` 对不存在的路径 **exit 1**，但 stdout 仍是一份结构完整的空
/// `<lists><list></list></lists>`，错误只在 stderr。而空仓库 `@0` 是 **exit 0**
/// 加同样的空清单——**两者在 stdout 上一模一样**。
///
/// 若忽略退出码，一个打错的 URL 会得到空的服务器集合，而
/// 「服务器有、磁盘没有」的差集在空集上**恒为空** ⇒ 报告「没有漏收」。
/// 那就是用修 NB-2 的代码重新造一个 NB-2。
pub fn audit_server_set(repo_root: &str, rev: u64) -> Result<ServerAudit> {
    audit_server_set_within(repo_root, rev, SERVER_LIST_TIMEOUT)
}

/// 服务器清单（`svn ls -R`）最多等多久（GitHub 第 205 条）。
///
/// 那次报告里它跑了一个多小时还没完，jkk 开着就一直占着服务器和本机。大仓库正常要跑多久
/// 没实测过（第 79 条）；10 分钟是往宽里拍的，宁可放过慢的也不误判。超时落成
/// [`ServerAudit::NotChecked`]：这条检查是锦上添花，没验成不该报错。
pub const SERVER_LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// 同 [`audit_server_set`]，服务器清单最多等 `timeout`。测试用它验证超时的落点。
pub fn audit_server_set_within(
    repo_root: &str,
    rev: u64,
    timeout: std::time::Duration,
) -> Result<ServerAudit> {
    audit_inner(
        repo_root,
        rev,
        &BTreeSet::new(),
        &BTreeSet::new(),
        None,
        timeout,
    )
}

/// `gone`：墓碑路径，从「服务器有、本地没有」里剔除。`pending`：update 删掉、还没跟进的
/// 候选（[`removed_since_baseline`]），减掉排除节点下面的之后同样剔除。
fn audit_inner(
    repo_root: &str,
    rev: u64,
    gone: &BTreeSet<String>,
    pending: &BTreeSet<String>,
    // 后台核对的登记（见 [`audit_server_set_at_baseline`]）。`None`：调用方是持锁的流程，或测试
    read: Option<svn_lock::BackgroundRead>,
    timeout: std::time::Duration,
) -> Result<ServerAudit> {
    let cfg = read_config(repo_root)?;
    let scope = WScope::for_repo(repo_root, &cfg)?;
    if scope.roots().is_empty() {
        return Ok(ServerAudit::NotChecked {
            reason: "白名单是空的，没有核对范围。".to_string(),
        });
    }
    let units = enumerate_wcs(repo_root, &cfg.whitelist)?;

    // 服务器侧集合：每个记账单位用它自己的 url(P) 列，所有单位一次 `svn ls -R`
    // （计划 2026-11-09 Task 5）。每个 target 一个 `<list>`、按传入顺序（实测 M9），按顺序对回。
    let targets: Vec<String> = units
        .iter()
        .map(|u| format!("{}@{rev}", u.url.trim_end_matches('/')))
        .collect();
    let names = || {
        units
            .iter()
            .map(|u| u.wc_root.as_str())
            .collect::<Vec<_>>()
            .join("、")
    };
    // 登记着读代数：同步拿锁时先加代数再等登记做完，所以这里读到的值不会漏掉还没开始等的同步
    let generation = read.as_ref().map(|_| svn_lock::sync_generation(repo_root));
    drop(read);
    // 带超时：卡住的 `svn ls -R` 不能一直跑下去（第 205 条）
    let listed =
        run_svn_targets_deadline(repo_root, &["ls", "-R", "--xml", "--"], &targets, timeout);
    // 之后的 `dirty_fixes`、`trimmed_roots` 又要读 wc.db。联网这段里开始、还在跑的同步，重新登记时
    // 被拒；开始又结束了的，代数对不上（第二轮独立 review 第 2 条）：前面读的 floor、枚举、待确认的
    // 消失文件都是同步之前的，拿去和同步之后的磁盘比会报出假的漏收，这次作废
    let _read = match generation {
        Some(before) => {
            let read = svn_lock::background_read(repo_root)?;
            if svn_lock::sync_generation(repo_root) != before {
                return Err(GitError::new(
                    "svn_audit_superseded",
                    "核对途中工作副本被同步改过，这次的结论作废，下次核对重跑。",
                ));
            }
            Some(read)
        }
        None => None,
    };
    let outputs = match listed {
        Ok(x) => x,
        Err(e) => {
            // 一个单位没列成就整体判「没验成」（svn 对整条命令 exit 1，实测 M10）。
            // 「其余的都对得上所以 Matched」是这条检查最坏的结论——它要防的就是
            // 「以为受保护、实际没有」。
            return Ok(ServerAudit::NotChecked {
                reason: format!(
                    "列举 {} 的服务器内容失败：{}",
                    failing_units(&units, &e.message).unwrap_or_else(names),
                    e.message
                ),
            });
        }
    };
    let mut lists = Vec::new();
    for xml in &outputs {
        match parse_lists(xml) {
            Ok(l) => lists.extend(l),
            // revision 不存在时 svn 把 XML 截断在半路（实测 P2），解析会失败。
            // 这条检查是锦上添花，不该让打开仓库失败——落成 NotChecked。
            Err(e) => {
                return Ok(ServerAudit::NotChecked {
                    reason: format!("解析 {} 的服务器清单失败：{}", names(), e.message),
                })
            }
        }
    }
    if lists.len() != units.len() {
        return Ok(ServerAudit::NotChecked {
            reason: format!(
                "svn ls 对 {} 个单位返回了 {} 份清单，没法对回各自的目录",
                units.len(),
                lists.len()
            ),
        });
    }
    let mut server: BTreeSet<String> = BTreeSet::new();
    for (unit, listed) in units.iter().zip(lists) {
        let unit_url = unit.url.trim_end_matches('/');
        // **单文件记账单位**：白名单条目可以是一个具体文件（设计明确支持，
        // 见 `is_w_file` 的文档）。那时这个单位的 url 直接指向那个文件，
        // 2026-09-16 实测 `svn ls -R --xml <url>/Code/notes.txt@N` 返回：
        //
        // ```text
        // <list path=".../Code/notes.txt"><entry kind="file"><name>notes.txt</name>
        // ```
        //
        // 照「接前缀」的通则拼出来是 `Code/notes.txt/notes.txt` —— 一个磁盘上
        // 永远不存在的路径，落进 missing 差集，变成一条对**完全健康的仓库**
        // 常挂不下的误报。`svn_health` 里有同一个相等分支，这里补上。
        let unit_is_file = listed.entries.len() == 1
            && listed.entries[0].kind == "file"
            && unit_url
                .to_lowercase()
                .ends_with(&format!("/{}", listed.entries[0].name.to_lowercase()));

        for entry in listed.entries {
            // 目录也是 entry（实测），只要文件。
            if entry.kind != "file" {
                continue;
            }
            // `<name>` 是**相对 `<list path>`** 的递归路径（实测 N4），
            // 接上这个单位在仓库里的位置才是仓库内相对路径。
            let rel = if unit_is_file {
                unit.wc_root.trim_end_matches('/').to_string()
            } else {
                format!("{}/{}", unit.wc_root.trim_end_matches('/'), entry.name)
            };
            server.insert(rel);
        }
    }
    // 与 git 侧**同一套**判据过滤：服务器上的美术资产本来就不该进 git，
    // 不过滤的话每个真实工程一打开就报几千条。「尊重 .gitignore」时被它排除的
    // 同样不算——那些文件用户明确选了不交给 git。
    let server = scope.filter(server.iter().map(String::as_str))?;

    // 比的是**服务器该有的那个集合**，不是磁盘上现有的（spec §6.3.1）。
    //
    // # 为什么不能直接用 `expected_set`
    //
    // 它遍历磁盘。而 §16.1 放松「工作副本必须干净」之后，用户本地 `svn delete`
    // 掉的文件**服务器上有、磁盘上没有**——正好落进 `server − disk` 这个差集，
    // 于是每一次本地删除都会被报成「服务器上有代码文件不在本地，git 没在保护它」。
    //
    // 那是彻头彻尾的误报：那个文件恰恰**在基线里**（录制时从 BASE 取回来了），
    // git 保护得好好的，用户只是主动删了它。而这条提示的措辞是在指控
    // `--set-depth=exclude` 那类**用户不知情**的漏收——方向完全相反。
    //
    // 误报的代价不止是噪音：它会让用户学会忽略这条提示，而这条提示要抓的那类
    // 缺陷（磁盘上压根看不见的漏收）是四道检查全绿时唯一的信号。
    let expected = match dirty_fixes(repo_root, &cfg, &units) {
        Ok(fixes) => server_expected_set(repo_root, &scope, &fixes)?,
        // 读不到脏清单（比如白名单里有 obstructed）时**不猜**。这条检查是锦上添花，
        // 退回 `NotChecked` 比拿一个可能误报的集合去指控用户强。
        Err(e) => {
            return Ok(ServerAudit::NotChecked {
                reason: format!(
                    "读不到白名单内的本地改动，没法判断哪些缺失是你自己删的：{}",
                    e.message
                ),
            })
        }
    };

    // 被裁掉的子树读不出来时一个都不剔：剔错的代价是把真正的漏收藏掉
    let skip = if pending.is_empty() {
        BTreeSet::new()
    } else {
        match trimmed_roots(repo_root, &units) {
            Ok(trimmed) => outside_excluded(pending, &trimmed),
            Err(e) => {
                log::warn!(
                    "找不出被裁掉的子树，服务器侧核对不剔除已消失的文件：{}",
                    e.message
                );
                BTreeSet::new()
            }
        }
    };

    // **只报这一个方向。** 反方向（磁盘有、服务器没有）是「本地新增还没 svn add」，
    // 完全正常；报了就是噪音，而噪音会让用户学会忽略这条提示。
    let missing: Vec<String> = server
        .difference(&expected)
        .filter(|p| !gone.contains(*p) && !skip.contains(*p))
        .cloned()
        .collect();
    if missing.is_empty() {
        return Ok(ServerAudit::Matched);
    }
    let total = missing.len();
    Ok(ServerAudit::Missing {
        files: missing.into_iter().take(MAX_LISTED).collect(),
        total,
    })
}

#[cfg(test)]
mod tests {
    use super::outside_excluded;
    use std::collections::BTreeSet;

    #[test]
    fn only_paths_at_or_under_an_excluded_node_are_kept_out() {
        let pending: BTreeSet<String> =
            ["Code/Deep/D.cs", "Code/DeepX.cs", "Code/a.cs", "Code/B.cs"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        // `code/A.cs`：大小写与判定里的不一致，比宽，照样算在排除节点下
        let excluded: BTreeSet<String> = ["Code/Deep", "code/A.cs"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let got: Vec<String> = outside_excluded(&pending, &excluded).into_iter().collect();
        // `Code/DeepX.cs` 只是前缀相同，不在 `Code/Deep` 下面
        assert_eq!(got, ["Code/B.cs", "Code/DeepX.cs"]);
    }
}
