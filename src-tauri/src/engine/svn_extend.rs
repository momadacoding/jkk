//! 纳入更多扩展名（计划 `docs/superpowers/plans/2026-12-03-svn-append-extensions-decisions.md`）。
//!
//! # 为什么不能只改配置
//!
//! 判 W-file 的口径是配置（`WScope`），git 看得见什么由 `.git/info/exclude` 决定，git 记着什么由
//! 基线决定。三者任一不同步，纳入集合核对就报 `include_set_mismatch`，跟进、更新、交付全停；更糟的是
//! exclude 换了而基线没跟上时，新纳入的文件在 git 里是未跟踪的，工具栏 Stash（`-u`）会把它们收走、
//! 从磁盘删掉。所以 [`append_extensions`] 把「写配置 → 写 exclude → 重建基线」放在调用方持有的同一把
//! 同步锁里，失败时把前两样逐字节写回。
//!
//! 当前分支跟进到新基线由前端接着发起（现成的「跟进」流程）：跟进自己拿锁，冲突框、报告框都在前端。
//! 两步之间的状态是「分支落后基线」，横幅本来就有「跟进」按钮。
//!
//! # 只追加，不删除
//!
//! 删除扩展名要把已跟踪的文件从基线和所有分支里摘掉，牵扯历史提交和 stash，代价大于收益。

use crate::engine::svn_cli::run_svn_fresh;
use crate::engine::svn_config::{
    config_path, read_config, replace_file, set_extensions, validate_new_extensions, SvnConfig,
    BASELINE_BRANCH,
};
use crate::engine::svn_exclude::{generate_exclude, is_our_header, write_exclude};
use crate::engine::svn_follow::{attached_branch, branch_baseline, require_index_free};
use crate::engine::svn_include_check::expected_set;
use crate::engine::svn_init::{rebuild_baseline, RebuildReport};
use crate::engine::svn_preflight::svn_targets;
use crate::engine::svn_scope::{baseline_files, WScope};
use crate::engine::svn_sync::{check_sync, SyncVerdict};
use crate::engine::svn_sync_check::{check_git_idle, rev_parse};
use crate::engine::svn_wc::peg_safe;
use crate::engine::svn_xml::{parse_update_status, UpdateStatusEntry};
use crate::error::{GitError, Result};
use serde::Serialize;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

/// 预览里每个清单最多带回的路径数，其余只计数。
pub const MAX_LISTED: usize = 200;

/// 一组路径：总数，以及按路径排序的前 [`MAX_LISTED`] 条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed<T> {
    pub total: usize,
    pub paths: Vec<T>,
}

impl<T> Listed<T> {
    fn of(mut all: Vec<T>) -> Self {
        let total = all.len();
        all.truncate(MAX_LISTED);
        Self { total, paths: all }
    }
}

/// 挡住追加的一个条目：路径与 SVN 状态（`deleted` / `missing` / `replaced` / `conflicted` …）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Blocking {
    pub path: String,
    pub status: String,
}

/// 追加之前给人看的预览。**纯读**：不拿锁、不写任何文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionsPreview {
    /// 现在的扩展名清单。
    pub current: Vec<String>,
    /// 规范化之后真正要追加的（去空白、同批去重）。
    pub added: Vec<String>,
    /// 磁盘上白名单里会因此纳入 git 的文件数（含不在 SVN 里的）。
    pub files: usize,
    /// SVN 说本地改过的（内容或属性）：跟进之后出现在「本地改动」里。
    pub modified: Listed<String>,
    /// 已 `svn add`、还没提交的：不进基线，跟进之后显示成新文件。
    pub svn_added: Listed<String>,
    /// 不在 SVN 里的（unversioned / ignored）文件数：也会显示成新文件。
    pub unversioned: usize,
    /// 本地删了、丢了、替换了、冲突了的：有一条就不能追加，先在 TortoiseSVN 里提交或还原。
    pub blocking: Listed<Blocking>,
}

/// 追加完成的结果。前端拿到之后接着发起「跟进」。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppendReport {
    /// 追加之后的完整清单。
    pub extensions: Vec<String>,
    pub added: Vec<String>,
    pub rebuild: RebuildReport,
}

fn invalid(msg: impl Into<String>) -> GitError {
    GitError::new("svn_extensions_invalid", msg)
}

/// 把用户输入整理成要追加的扩展名。拒绝的情形都在这里，执行与预览走同一道。
///
/// - 去掉首尾空白，空的跳过；同一批里大小写不同的重复只留第一个
/// - 不收 `*`：白名单目录里会一下纳入全部美术资源和二进制文件（决策日志「方案取舍」）
/// - 必须以 `.` 开头、过 [`validate_new_extensions`]（全角字符、连续句点都在那里挡）
/// - 已经被清单里某一项覆盖的拒绝：W-file 按后缀判（`svn_scope::path_is_w`，不分大小写），
///   有 `.md` 时再加 `.MD`、`.x.md` 什么都不会多收，重建一遍基线只是白动一次指针
pub fn normalize_requested(current: &[String], requested: &[String]) -> Result<Vec<String>> {
    if current.iter().any(|c| c == "*") {
        return Err(invalid(
            "扩展名清单里已经有 *，白名单目录里的文件已经全部纳入了。",
        ));
    }
    let mut out: Vec<String> = Vec::new();
    for raw in requested {
        let e = raw.trim();
        if e.is_empty() {
            continue;
        }
        if e == "*" {
            return Err(invalid(
                "不能追加 *：白名单目录里的美术资源、二进制文件会一下全部纳入 git。请逐个写出要纳入的扩展名。",
            ));
        }
        if !e.starts_with('.') {
            return Err(invalid(format!("扩展名 {e:?} 要以英文句点开头，例如 .md")));
        }
        validate_new_extensions(&[e.to_string()]).map_err(|err| invalid(err.message))?;
        if out.iter().any(|o| o.eq_ignore_ascii_case(e)) {
            continue;
        }
        out.push(e.to_string());
    }
    if out.is_empty() {
        return Err(invalid("没有要追加的扩展名。"));
    }
    for e in &out {
        let lower = e.to_lowercase();
        if let Some(c) = current.iter().find(|c| lower.ends_with(&c.to_lowercase())) {
            return Err(invalid(if c.eq_ignore_ascii_case(e) {
                format!("{e} 已经在扩展名清单里了。")
            } else {
                format!("{e} 已经被清单里的 {c} 覆盖了，不用再加。")
            }));
        }
    }
    Ok(out)
}

/// 预览（计划 §4.1）。
pub fn preview_extensions(repo: &str, requested: &[String]) -> Result<ExtensionsPreview> {
    let cfg = read_config(repo)?;
    let added = normalize_requested(&cfg.extensions, requested)?;
    preview_with(repo, &cfg, &added)
}

/// 追加之后的配置（只换扩展名清单）。
fn with_added(cfg: &SvnConfig, added: &[String]) -> SvnConfig {
    let mut next = cfg.clone();
    next.extensions.extend(added.iter().cloned());
    next
}

fn preview_with(repo: &str, cfg: &SvnConfig, added: &[String]) -> Result<ExtensionsPreview> {
    let next = with_added(cfg, added);
    let old_scope = WScope::plain(&cfg.whitelist, &cfg.extensions);
    let new_scope = WScope::for_repo(repo, &next)?;

    // 磁盘上新纳入的：按新扩展名遍历，去掉原来就算 W-file 的（单文件白名单条目不过扩展名过滤，
    // 两边都会收它），再按「尊重 .gitignore」去掉被挡住的
    let mut disk: BTreeSet<String> = expected_set(repo, &cfg.whitelist, added)?;
    let already: BTreeSet<String> = old_scope
        .w_paths(disk.iter().map(String::as_str))
        .into_iter()
        .map(str::to_string)
        .collect();
    disk.retain(|p| !already.contains(p));
    new_scope.retain_not_ignored(&mut disk)?;

    let entries = status_entries(repo, cfg)?;
    let newly = {
        let in_new = new_scope.filter(entries.iter().map(|e| e.path.as_str()))?;
        let in_old: BTreeSet<&str> = old_scope
            .w_paths(entries.iter().map(|e| e.path.as_str()))
            .into_iter()
            .collect();
        move |p: &str| in_new.contains(p) && !in_old.contains(p)
    };

    let mut modified = Vec::new();
    let mut svn_added = Vec::new();
    let mut blocking = Vec::new();
    let mut unversioned = 0usize;
    for e in &entries {
        if matches!(e.item.as_str(), "unversioned" | "ignored") {
            // 不在 SVN 里的目录只报一条，不递归：按磁盘上它底下新纳入的文件计数
            let prefix = format!("{}/", e.path);
            unversioned += if disk.contains(&e.path) {
                1
            } else {
                disk.iter().filter(|p| p.starts_with(&prefix)).count()
            };
            continue;
        }
        if !newly(&e.path) {
            continue;
        }
        if let Some(status) = blocking_status(e) {
            blocking.push(Blocking {
                path: e.path.clone(),
                status,
            });
        } else if e.item == "added" {
            svn_added.push(e.path.clone());
        } else if e.item == "modified" || e.props == "modified" {
            modified.push(e.path.clone());
        }
    }
    modified.sort();
    svn_added.sort();
    blocking.sort_by(|a, b| a.path.cmp(&b.path));

    Ok(ExtensionsPreview {
        current: cfg.extensions.clone(),
        added: added.to_vec(),
        files: disk.len(),
        modified: Listed::of(modified),
        svn_added: Listed::of(svn_added),
        unversioned,
        blocking: Listed::of(blocking),
    })
}

/// 挡住追加的状态。
///
/// 删除、丢失的文件会按 SVN BASE 录进基线，而 HEAD 与磁盘都没有：跟进判成「磁盘是旧内容」要求手动
/// 跟进，手动跟进的 rebase 又会把文件写回磁盘，等于撤销用户的 `svn rm`。替换、冲突、半更新的节点
/// 录不出确定的内容（重建的 R1 对冲突也会拒绝，这里提前说清是哪几个文件）。
fn blocking_status(e: &UpdateStatusEntry) -> Option<String> {
    if e.tree_conflicted || e.props == "conflicted" {
        return Some("conflicted".to_string());
    }
    match e.item.as_str() {
        "deleted" | "missing" | "replaced" | "conflicted" | "obstructed" | "incomplete" => {
            Some(e.item.clone())
        }
        _ => None,
    }
}

/// 白名单里有本地状态的条目（含 unversioned / ignored）。现跑，不进扫描缓存：SVN 的 modified 是查询
/// 那一刻拿磁盘和 pristine 比出来的，用户改文件不写 wc.db（理由同 `svn_mismatch` 模块头）。
fn status_entries(repo: &str, cfg: &SvnConfig) -> Result<Vec<UpdateStatusEntry>> {
    let mut out = Vec::new();
    for t in svn_targets(repo, &cfg.whitelist)? {
        let xml = run_svn_fresh(
            repo,
            &[
                "status",
                "--xml",
                "--no-ignore",
                "--ignore-externals",
                "--non-interactive",
                "--",
                &peg_safe(&t),
            ],
        )?;
        out.extend(parse_update_status(&xml)?.entries);
    }
    Ok(out)
}

/// 追加扩展名（计划 §4.2）。**调用方必须持有移动基线的同步锁**（`commands::svn::hold_for_baseline_move`）。
///
/// 成功时配置、exclude、基线三者一致，HEAD、索引、磁盘都没动，当前分支落后新基线。失败时配置与
/// exclude 逐字节写回、基线指针没动（重建只在最后一步以旧 OID 为条件移动指针）。
pub fn append_extensions(repo: &str, requested: &[String]) -> Result<AppendReport> {
    // 先收拾上一次没收尾的：之后读到的配置才是和基线对得上的那份
    settle_interrupted(repo)?;
    let cfg = read_config(repo)?;
    let added = normalize_requested(&cfg.extensions, requested)?;
    let originals = Originals::paths(repo);

    let preview = preview_with(repo, &cfg, &added)?;
    if preview.blocking.total > 0 {
        return Err(blocked(&preview.blocking));
    }
    refuse_unless_on_a_branch(repo)?;
    refuse_unless_in_sync(repo)?;

    let next = with_added(&cfg, &added);
    let saved = originals.save()?;
    let done = set_extensions(repo, &next.extensions)
        .and_then(|()| write_exclude(repo, &generate_exclude(&cfg.whitelist, &next.extensions)))
        .and_then(|()| rebuild_baseline(repo));
    match done {
        Ok(rebuild) => {
            saved.discard();
            Ok(AppendReport {
                extensions: next.extensions,
                added,
                rebuild,
            })
        }
        Err(e) => Err(saved.restore_after(repo, e)),
    }
}

fn blocked(list: &Listed<Blocking>) -> GitError {
    let mut lines: Vec<String> = list
        .paths
        .iter()
        .take(20)
        .map(|b| format!("  {}（{}）", b.path, b.status))
        .collect();
    if list.total > lines.len() {
        lines.push(format!("  ……共 {} 个", list.total));
    }
    GitError::new(
        "svn_extensions_blocked",
        format!(
            "这些文件在 SVN 里被删除、丢失、替换或冲突了。现在纳入，跟进会把删掉的文件按 SVN 里的旧内容\
             放回磁盘，冲突的也没法确定该是哪一版：\n{}\n\
             请先在 TortoiseSVN 里提交或还原它们，再来纳入。什么都没改动。",
            lines.join("\n")
        ),
    )
}

/// HEAD 附着在非基线分支上，且这条分支从某条基线分出来——与跟进的前提相同（`svn_follow::prepare`）。
///
/// 纳入之后前端立刻跟进；跟进拒绝的话基线已经换了，新纳入的文件在 HEAD 里没有、在 exclude 里放行，
/// 挂成未跟踪（在 `svn/base` 上时还会同时显示成已暂存的删除），工具栏 Stash（`-u`）会把本地改过的
/// 也收走。所以跟进做不了的，纳入也不做（独立 review 第 M1 条）。
fn refuse_unless_on_a_branch(repo: &str) -> Result<()> {
    let ours = |e: GitError| {
        GitError::new(
            "svn_extensions_needs_branch",
            format!(
                "{}\n纳入之后要立刻把当前分支跟进到新基线，跟进做不了就不能纳入。什么都没改动。",
                e.message
            ),
        )
    };
    attached_branch(repo).map_err(ours)?;
    let head = rev_parse(repo, "HEAD")?;
    let base = rev_parse(repo, &format!("refs/heads/{BASELINE_BRANCH}"))?;
    branch_baseline(repo, &head, &base).map_err(ours)?;
    // 跟进开头另外两道（第二轮 review 低危第 1 条）：没做完的 merge / rebase / cherry-pick、
    // 暂存区里的冲突，以及别的 git 进程拿着的索引锁
    let busy = |e: GitError| {
        GitError::new(
            "svn_extensions_git_busy",
            format!(
                "{}\n纳入之后要立刻跟进，现在跟进不了，所以先不纳入。什么都没改动。",
                e.message
            ),
        )
    };
    check_git_idle(repo, "svn_extensions_git_busy", "纳入").map_err(busy)?;
    require_index_free(repo).map_err(busy)?;
    Ok(())
}

/// 有没有上一次纳入留下的备份。只看文件在不在，不拿锁：打开框时据此决定要不要拿锁收拾。
pub fn interrupted(repo: &str) -> bool {
    Originals::paths(repo)
        .files
        .iter()
        .any(|(bak, _)| bak.exists())
}

/// 上一次纳入没收尾留下的备份：进程在重建中途退出、写回失败、或者备份没删掉（被占用）。
///
/// 按基线判断那次成没成：基线里有只归新扩展名管的文件，说明指针已经发布（R4 是最后一步），只删备份；
/// 没有，说明指针没动，把原件写回再删备份。两种都可以重复做，中途再失败下次照样收拾。
/// 认不出备份时原样留着，报 `svn_extensions_backup_exists` 说明怎么手工收拾。调用方持同步锁。
///
/// 那次成了、但新扩展名一个文件都没收进来时，会被当成没成、退回原配置。基线里本来就没有这类文件，
/// 退回去三者照样一致，只是要再纳入一次。
pub fn settle_interrupted(repo: &str) -> Result<()> {
    settle_inner(repo).map_err(|e| {
        if e.code == "svn_extensions_backup_exists" {
            e
        } else {
            GitError::new(
                &e.code,
                format!(
                    "收拾上一次没收尾的「纳入更多扩展名」时出错，备份留着，下次再试：{}",
                    e.message
                ),
            )
        }
    })
}

fn settle_inner(repo: &str) -> Result<()> {
    let o = Originals::paths(repo);
    let [(cfg_bak, _), (ex_bak, ex_path)] = &o.files;
    if !cfg_bak.exists() && !ex_bak.exists() {
        return Ok(());
    }
    let current = read_config(repo).map_err(|e| o.unsettled(&e.message))?;
    let switched_exclude = generate_exclude(&current.whitelist, &current.extensions);
    let exclude_is_switched =
        std::fs::read(ex_path).ok().as_deref() == Some(switched_exclude.as_bytes());
    let rolled_back = match std::fs::read(cfg_bak) {
        Ok(old_bytes) => {
            let old = backup_extensions(&old_bytes)
                .ok_or_else(|| o.unsettled("配置的备份读不出扩展名清单"))?;
            if baseline_has_new_scope(repo, &current, &old)? {
                false
            } else {
                restore_config(repo, &old_bytes, &old)?;
                // exclude 的备份不在时（写回时 exclude 先回去了、或者原来就没有），只有已经换成新规则的
                // 才按旧清单重新生成；别的样子多半就是原件，不去碰
                if ex_bak.exists() || exclude_is_switched {
                    restore_exclude(ex_bak, ex_path, &current.whitelist, &old)?;
                }
                true
            }
        }
        // 只剩 exclude 的备份：删备份删到一半（那次成了），或者写回写到一半（配置已经写回）。
        // exclude 与配置对得上就是前者
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if exclude_is_switched {
                false
            } else {
                restore_exclude(ex_bak, ex_path, &current.whitelist, &current.extensions)?;
                true
            }
        }
        Err(e) => return Err(e.into()),
    };
    for bak in [cfg_bak, ex_bak] {
        if let Err(e) = std::fs::remove_file(bak) {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("删不掉纳入扩展名的备份 {}：{e}", bak.display());
            }
        }
    }
    log::info!(
        "上一次纳入扩展名没有收尾，已{}",
        if rolled_back {
            "把配置与 exclude 写回那次之前的原件"
        } else {
            "确认那次已经完成，删掉了备份"
        }
    );
    Ok(())
}

/// 把配置的扩展名退回原件的。
///
/// 备份之后别的键没被改过（只有纳入写过）就逐字节写回；改过——设置里存 SVN 用户名不拿同步锁，可能
/// 落在纳入进行中、或者中断之后收拾之前——就只改 `extensions` 这一个键，不抹掉别人的改动（第二轮
/// review 低危第 2 条）。
fn restore_config(repo: &str, original: &[u8], old_extensions: &[String]) -> Result<()> {
    let path = config_path(repo);
    let without_extensions = |bytes: &[u8]| {
        serde_json::from_slice::<serde_json::Value>(bytes)
            .ok()
            .map(|mut v| {
                if let Some(map) = v.as_object_mut() {
                    map.remove("extensions");
                }
                v
            })
    };
    let now = std::fs::read(&path).ok();
    let untouched = match (
        now.as_deref().and_then(without_extensions),
        without_extensions(original),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    if untouched {
        put_atomically(&path, original)?;
        Ok(())
    } else {
        set_extensions(repo, old_extensions)
    }
}

/// exclude 退回原件。备份看起来不完整（断电时没写完：不是我们的文件头、带 NUL、不以换行结尾）
/// 就按清单重新生成，绝不把坏的照抄回去——那会丢掉 `.svn/` 那一行（第二轮 review 第 M-B 条）。
fn restore_exclude(
    bak: &Path,
    path: &Path,
    whitelist: &[String],
    extensions: &[String],
) -> Result<()> {
    let bytes = match std::fs::read(bak) {
        Ok(b) if exclude_looks_whole(&b) => b,
        Ok(_) => {
            log::warn!("exclude 的备份 {} 不完整，按清单重新生成", bak.display());
            generate_exclude(whitelist, extensions).into_bytes()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            generate_exclude(whitelist, extensions).into_bytes()
        }
        Err(e) => return Err(e.into()),
    };
    put_atomically(path, &bytes)?;
    Ok(())
}

fn exclude_looks_whole(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    !text.contains('\0') && text.ends_with('\n') && is_our_header(text.lines().next())
}

/// 备份里的扩展名清单。只取这一个键：白名单不会被追加改动，其余键也不归这里管。
fn backup_extensions(bytes: &[u8]) -> Option<Vec<String>> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    v.get("extensions")?
        .as_array()?
        .iter()
        .map(|e| e.as_str().map(str::to_string))
        .collect()
}

/// 基线里有没有「按现在的清单算 W-file、按备份的清单不算」的文件。
fn baseline_has_new_scope(repo: &str, current: &SvnConfig, old: &[String]) -> Result<bool> {
    let files = baseline_files(repo)?;
    let now = WScope::plain(&current.whitelist, &current.extensions);
    let before = WScope::plain(&current.whitelist, old);
    Ok(now
        .w_paths(files.iter().map(String::as_str))
        .into_iter()
        .any(|p| before.w_paths([p]).is_empty()))
}

/// 判定必须是 InSync，当前分支不落后基线。否则这次重建会把「跟进外部提交」混进来，报告说不清楚
/// 哪些是新纳入的；分支落后时跟进还可能先撞上别的冲突。
fn refuse_unless_in_sync(repo: &str) -> Result<()> {
    let status = check_sync(repo)?;
    if !matches!(status.verdict, SyncVerdict::InSync) {
        return Err(GitError::new(
            "svn_extensions_not_in_sync",
            "SVN 那边有还没跟进的内容，或者工作副本的状态不对。请先按顶部横幅的提示处理（跟进、更新），\
             再来纳入新的扩展名。什么都没改动。",
        ));
    }
    if status.head_behind_base {
        return Err(GitError::new(
            "svn_extensions_not_in_sync",
            "当前分支落后基线。请先点顶部横幅上的「跟进」，再来纳入新的扩展名。什么都没改动。",
        ));
    }
    Ok(())
}

/// 配置与 exclude 的原件：路径与备份位置。
struct Originals {
    files: [(PathBuf, PathBuf); 2],
}

/// 已经读进内存、也写好了备份的原件。
struct Saved {
    files: Vec<(PathBuf, PathBuf, Option<Vec<u8>>)>,
}

const BACKUP_SUFFIX: &str = "jkk-append.bak";

fn backup_of(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(BACKUP_SUFFIX);
    path.with_file_name(name)
}

impl Originals {
    fn paths(repo: &str) -> Self {
        let config = config_path(repo);
        let exclude = Path::new(repo).join(".git").join("info").join("exclude");
        Self {
            files: [(backup_of(&config), config), (backup_of(&exclude), exclude)],
        }
    }

    /// 认不出备份、没法自动收拾时的错误。备份原样留着：里面可能是唯一一份原件。
    fn unsettled(&self, why: &str) -> GitError {
        let left: Vec<String> = self
            .files
            .iter()
            .filter(|(bak, _)| bak.exists())
            .map(|(bak, _)| format!("  {}", bak.display()))
            .collect();
        GitError::new(
            "svn_extensions_backup_exists",
            format!(
                "上一次纳入扩展名没有收尾，留下了备份，jkk 没法自动收拾（{why}）：\n{}\n\
                 备份本该是那次之前的原件，但现在读不出来，可能是断电时没写完的，不一定能用。手工收拾：\
                 关掉 jkk，用文本编辑器打开备份看一眼——是完整的 JSON，就把它复制回原位置（去掉 \
                 .{BACKUP_SUFFIX} 后缀）；不是，就不要用它。两种情况最后都删掉备份，再打开 jkk。\
                 什么都没改动。",
                left.join("\n")
            ),
        )
    }

    /// 读出原件、写好备份。exclude 不存在时记为 `None`，还原时删掉新写的那份。
    fn save(&self) -> Result<Saved> {
        let mut files = Vec::with_capacity(self.files.len());
        for (bak, path) in &self.files {
            let bytes = match std::fs::read(path) {
                Ok(b) => Some(b),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            // 备份落盘之后才动原件：断电时宁可备份没写成、原件没动，也不要原件换了、备份是空的
            if let Some(b) = &bytes {
                if let Err(e) = put_atomically(bak, b) {
                    let saved = Saved { files };
                    saved.discard();
                    return Err(e.into());
                }
            }
            files.push((bak.clone(), path.clone(), bytes));
        }
        Ok(Saved { files })
    }
}

impl Saved {
    /// 成功：删掉备份。删不掉只是留一个文件，下次追加时会被认出来、提示人处理。
    fn discard(&self) {
        for (bak, _, _) in &self.files {
            let _ = std::fs::remove_file(bak);
        }
    }

    /// 失败：把原件写回，删掉备份。写回也失败时**留着备份**，错误里写明怎么手工恢复。
    fn restore_after(self, repo: &str, e: GitError) -> GitError {
        let config = config_path(repo);
        let mut failed = Vec::new();
        for (bak, path, bytes) in &self.files {
            let r: std::result::Result<(), String> = match bytes {
                // 配置只退扩展名这一个键，纳入进行中别处存的键（SVN 用户名）留着
                Some(b) if *path == config => match backup_extensions(b) {
                    Some(old) => restore_config(repo, b, &old).map_err(|e| e.message),
                    None => put_atomically(path, b).map_err(|e| e.to_string()),
                },
                Some(b) => put_atomically(path, b).map_err(|e| e.to_string()),
                None => match std::fs::remove_file(path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                    _ => Ok(()),
                },
            };
            match r {
                Ok(()) => {
                    let _ = std::fs::remove_file(bak);
                }
                Err(re) => failed.push(format!(
                    "  {}（{re}）：备份在 {}",
                    path.display(),
                    bak.display()
                )),
            }
        }
        if failed.is_empty() {
            return GitError::new(
                &e.code,
                format!(
                    "没有纳入新的扩展名，配置和规则已原样还原，基线没有动。\n\n{}",
                    e.message
                ),
            );
        }
        GitError::new(
            &e.code,
            format!(
                "没有纳入新的扩展名，基线没有动。{}\n\n另外：下面的文件没能还原，配置、规则与基线现在不一致，\
                 跟进、更新、交付都会报「纳入集合不一致」：\n{}\n备份留着。下次打开「SVN ▾ → 纳入更多扩展名…」\
                 时 jkk 会自动写回；也可以关掉 jkk，手工把备份复制回原位置（去掉 .{BACKUP_SUFFIX} 后缀）\
                 再删掉备份。",
                e.message,
                failed.join("\n")
            ),
        )
    }
}

/// 临时文件 + `sync_all` + rename。exclude 写一半最坏会缺掉末行的 `.svn/`（`svn_exclude::write_exclude`
/// 的文档注释），配置写一半会被读成「配置坏了」。少了 `sync_all`，断电后可能 rename 生效了而内容
/// 还是空的（同上）。
fn put_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_file_name(format!(
        "{}.jkk-append.tmp",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    })();
    written
        .and_then(|()| replace_file(&tmp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}
