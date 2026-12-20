//! `sync_in` 的未提交改动：S1 压栈、S10 取回（spec §7.3.1、§7.6.1）。
//!
//! # 身份靠 opid，不靠栈位置
//!
//! `stash@{0}` 是栈位置，任何一次新的 stash 都会把它挤走。所以：push 时把 opid
//! 写进 message，事后按 opid 在 reflog 里找；找到之后立刻钉一个
//! `refs/mygitclient/sync/<opid>`，此后一律按不可变 OID 操作。

use crate::engine::git_cli::{run_git, run_git_code, run_git_env, run_git_stdin_env};
use crate::engine::svn_include_check::normalize_roots;
use crate::engine::svn_journal::{self, Journal, Phase};
use crate::engine::svn_sync_check::unmerged_paths;
use crate::error::{GitError, Result};
use std::collections::BTreeSet;
use std::path::Path;

pub const MSG_PREFIX: &str = "mygitclient-sync:";

pub fn pin_ref(opid: &str) -> String {
    format!("refs/mygitclient/sync/{opid}")
}

/// `refs/stash` 当前指向谁；没有 stash 时 `None`。
pub fn read_stash_ref(repo: &str) -> Result<Option<String>> {
    let (code, out) = run_git_code(repo, &["rev-parse", "-q", "--verify", "refs/stash"])?;
    match code {
        0 => Ok(Some(out.trim().to_string())),
        // 1 = 不存在。128 是 ref 损坏，不能当成「没有」——同 `svn_baseline::read_baseline`
        1 => Ok(None),
        _ => Err(GitError::new(
            "sync_stash",
            format!("读 refs/stash 失败（rev-parse 退出 {code}）"),
        )),
    }
}

/// 按 opid 在 stash 的 reflog 里找我们那一条（§7.3.1 的确定性判定）。
pub fn find_by_opid(repo: &str, opid: &str) -> Result<Option<String>> {
    if read_stash_ref(repo)?.is_none() {
        return Ok(None); // 没有 refs/stash 时 `log -g` 会以 128 失败
    }
    let out = run_git(repo, &["log", "-g", "--format=%H %gs", "refs/stash"])?;
    // %gs 形如 `On work: mygitclient-sync:<opid>`（2026-09-25 实测）
    let tag = format!(": {MSG_PREFIX}{opid}");
    Ok(out
        .lines()
        .find(|l| l.trim_end().ends_with(&tag))
        .and_then(|l| l.split_whitespace().next())
        .map(str::to_string))
}

/// S1 ①–⑤。结束时 `j.phase == Stashed`。
pub fn stash_wip(repo: &str, j: &mut Journal, whitelist: &[String]) -> Result<()> {
    let roots = normalize_roots(whitelist);
    if roots.is_empty() {
        // spec §12.2：`git stash push --` 后面什么都不跟，压的就是整个仓库
        return Err(GitError::new(
            "sync_stash_empty_whitelist",
            "白名单是空的。空 pathspec 会让 stash 压走整个仓库，一律拒绝。",
        ));
    }
    // ① 写在 push 之前（§7.3.1）
    j.stash_ref_before = read_stash_ref(repo)?;
    j.phase = Phase::Stashing;
    svn_journal::write(repo, j)?;

    // ②
    let msg = format!("{MSG_PREFIX}{}", j.opid);
    let mut args: Vec<&str> = vec!["stash", "push", "-u", "-m", &msg, "--"];
    args.extend(roots.iter().map(String::as_str));
    if let Err(e) = run_git(repo, &args) {
        // push 失败时先看它到底落没落地：没落地就什么都没发生，journal 可以删
        if find_by_opid(repo, &j.opid)?.is_none() && read_stash_ref(repo)? == j.stash_ref_before {
            svn_journal::remove(repo)?;
        }
        return Err(e);
    }
    // ③–⑤
    settle_stashing(repo, j)
}

/// §7.3.1 的判定树：phase=stashing 之后 push 落没落地、落在哪。
///
/// 正常路径与崩溃恢复共用——恢复时读到 `stashing` 也走这里。
pub fn settle_stashing(repo: &str, j: &mut Journal) -> Result<()> {
    match find_by_opid(repo, &j.opid)? {
        Some(oid) => {
            // ④ 钉住：之后即使 stash 被外部 drop，对象也不会被 gc
            run_git(repo, &["update-ref", &pin_ref(&j.opid), &oid])?;
            j.stash_oid = Some(oid);
        }
        None => {
            if read_stash_ref(repo)? != j.stash_ref_before {
                return Err(GitError::new(
                    "sync_stash_lost",
                    "stash 栈变了，却找不到本次同步压的那一条——可能被外部工具 \
                     `git stash clear` / `drop` 过。为了不把别人的 WIP 当成你的，这里停下。\
                     请用 `git fsck --unreachable | findstr commit` 找回，或联系开发者。",
                ));
            }
            // push 没落地：白名单内本来就没有可压的改动（计划 A7）
            j.stash_oid = None;
        }
    }
    j.phase = Phase::Stashed; // ⑤
    svn_journal::write(repo, j)
}

#[derive(Debug, Clone, PartialEq)]
pub enum RestoreOutcome {
    Applied,
    /// apply 了，留下冲突标记；stash 保留（spec §13 S10 那一行）。
    Conflicted {
        files: Vec<String>,
    },
    /// 一个字节都没 apply：stash 里的未跟踪文件在磁盘上已经有同名的了（计划 A3）。
    Blocked {
        collisions: Vec<String>,
    },
}

/// S10：按 OID 取回。
pub fn restore_wip(repo: &str, oid: &str) -> Result<RestoreOutcome> {
    Ok(restore(repo, oid, false)?.0)
}

/// 手动跟进的 S10（分析 §6.11.1、W7）：先带 `--index`，保住暂存与未暂存的区分。
///
/// 第二个返回值：「已暂存」的状态没保住。实测 `--index` 有两种失败（git 2.51）：
///
/// - 暂存补丁打不到新 HEAD 上（`conflicts in index`）：什么都没写，退回不带 `--index`；
/// - 暂存打得上、未暂存的部分冲突（`Index was not unstashed`）：现场与不带 `--index` 冲突时相同，
///   直接走冲突出口，再 apply 一次只会撞上自己。
///
/// 退回之后暂存的那一份只在 stash 里：返回 `true` 时调用方**不能 drop**（Review 3 第 1 条，
/// 见 [`staged_only_paths`]）。
pub fn restore_wip_keeping_index(repo: &str, oid: &str) -> Result<(RestoreOutcome, bool)> {
    restore(repo, oid, true)
}

fn restore(repo: &str, oid: &str, keep_index: bool) -> Result<(RestoreOutcome, bool)> {
    let parents = stash_parents(repo, oid)?;
    // 带 `-u` 的 stash 有第三个父提交，里面是未跟踪文件。
    //
    // ⚠️ 必须在 apply **之前**查撞名：2026-09-25 实测，撞名时 git 先把已跟踪
    // 部分写上去、再在未跟踪上失败（退出 1、没有 `UU`）——半套 apply，而再
    // apply 一次又会撞上自己刚写下的改动。
    let mut same_file = Vec::new();
    if let Some(untracked) = parents.get(2) {
        let clashes = untracked_clashes(repo, untracked)?;
        // 真撞名时**一个字节都不动**：字节相同的那批也还没删
        if !clashes.collisions.is_empty() {
            return Ok((
                RestoreOutcome::Blocked {
                    collisions: clashes.collisions,
                },
                false,
            ));
        }
        same_file = clashes.same_file;
    }
    with_same_files_lifted(repo, &same_file, || {
        if keep_index {
            apply_keeping_index(repo, oid)
        } else {
            apply_plain(repo, oid).map(|o| (o, false))
        }
    })
}

/// 路径按字面解释：下面几处 `-- <path>` 的路径来自 git 自己的输出，文件名里的 `*`、`?`
/// 不能被当成通配符，一条命令改到别的文件上。
const LITERAL: [(&str, &str); 1] = [("GIT_LITERAL_PATHSPECS", "1")];

/// 手动跟进放回改动冲突之后（2026-11-19 使用报告问题 4、5）：新 HEAD 与新基线里**相同**的冲突文件，
/// 按跟进前的磁盘解决。返回仍要用户处理的冲突文件。
///
/// # 为什么会冲突
///
/// 分支落后基线时，跟进前的磁盘已经是 SVN 的新内容，git 却把这部分 SVN 改动也算成未提交改动收进了
/// stash。`stash apply` 以旧 HEAD 为基准，等于把 SVN 的改动再合一次：本地改动挨着 SVN 的改动
/// （问题 5），或 SVN 移动了文件、新 HEAD 那边被认成改名而 stash 那边只是「旧路径删除」（问题 4，
/// 新路径收在未跟踪部分、不参与三方合并），就报冲突。
///
/// # 为什么取跟进前的磁盘是对的
///
/// 新 HEAD 与新基线里这个文件相同，说明重放后的分支没给它带来任何东西；跟进只是让 git 的历史追上
/// 磁盘，磁盘内容应当不变（[`crate::engine::svn_follow_audit`] 的收尾核对按同一口径判对错）。结果
/// 就是用户点「跟进」之前的内容（与任何一次 stash apply 一样经过换行 / 过滤器），什么都不丢；stash
/// 备份由调用方照常处理。也包括本地提交改过、但用户在 rebase 冲突里解成了 SVN 版本的文件：放回的
/// 磁盘内容里带着那笔提交的改动，变成未提交改动，同样不丢东西（独立 review 第 5 条）。
///
/// 新 HEAD 与新基线不同的文件（问题 3）不碰：用户在 rebase 冲突里亲手解出的内容可以有意与跟进前
/// 不同。认不准跟进前样子的也不碰，留给用户：符号链接、子模块、只差大小写的路径（Windows 上
/// 改名检测会把冲突记在另一种大小写上），以及任何一步出错的文件。
///
/// 解决后索引里这个文件等于新 HEAD（未暂存），与跟进前「改动都没暂存」时的样子一致。
pub fn settle_untouched_conflicts(
    repo: &str,
    oid: &str,
    new_base: &str,
    files: &[String],
) -> Result<Vec<String>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let parents = stash_parents(repo, oid)?;
    let orig = parents[0].as_str();
    let untracked = parents.get(2).map(String::as_str);
    // 新 HEAD 与新基线不同的全部路径。`--no-renames`：改名两头都要算「不同」
    let replayed: BTreeSet<String> = run_git(
        repo,
        &[
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--name-only",
            new_base,
            "HEAD",
        ],
    )?
    .split('\0')
    .filter(|p| !p.is_empty())
    .map(str::to_string)
    .collect();
    let mut left = Vec::new();
    for p in files {
        if replayed.contains(p) {
            left.push(p.clone());
            continue;
        }
        // 一个文件出错不拖住别的：留在冲突里交给用户，比整步报错、已解决的几个也看不见要好
        // （独立 review 第 2 条）
        match settle_one(repo, oid, orig, untracked, p) {
            Ok(true) => {}
            Ok(false) => left.push(p.clone()),
            Err(e) => {
                log::warn!(
                    "放回冲突自动解决 {p} 失败，留给用户：{} {}",
                    e.code,
                    e.message
                );
                left.push(p.clone());
            }
        }
    }
    Ok(left)
}

/// 把 `p` 恢复成跟进前磁盘上的样子；认不准那个样子时返回 `false`，什么都不动。
fn settle_one(repo: &str, oid: &str, orig: &str, untracked: Option<&str>, p: &str) -> Result<bool> {
    // 跟进前磁盘上的样子：已跟踪部分（含改动），否则未跟踪部分
    let source = match regular_entry(repo, oid, p)? {
        Entry::Regular => Some(oid),
        Entry::Other => return Ok(false),
        Entry::Missing => match untracked {
            Some(u) => match regular_entry(repo, u, p)? {
                Entry::Regular => Some(u),
                Entry::Other => return Ok(false),
                Entry::Missing => None,
            },
            None => None,
        },
    };
    match source {
        Some(src) => {
            // checkout 写磁盘与索引（同时清掉冲突的几个阶段），reset 把索引退回新 HEAD
            run_git_env(repo, &["checkout", src, "--", p], &LITERAL)?;
            run_git_env(repo, &["reset", "-q", "--", p], &LITERAL)?;
            Ok(true)
        }
        // 两处都没有，只有 stash 明确记下了「删除」才算跟进前已经不在了：旧 HEAD 里有、stash 里没有。
        // 否则可能是路径对不上（大小写），删下去就是删掉用户的文件（独立 review 第 1 条）
        None if matches!(regular_entry(repo, orig, p)?, Entry::Regular) => {
            settle_as_absent(repo, p)
        }
        None => Ok(false),
    }
}

/// 跟进前磁盘上没有这个文件：从磁盘拿掉，索引退回新 HEAD（新 HEAD 里有它时显示为未暂存的删除）。
/// 磁盘上是目录之类的东西时不动，返回 `false`。
fn settle_as_absent(repo: &str, p: &str) -> Result<bool> {
    let full = Path::new(repo).join(p);
    match full.symlink_metadata() {
        Ok(m) if m.is_dir() => return Ok(false),
        Ok(_) => std::fs::remove_file(&full)?,
        Err(_) => {}
    }
    run_git_env(repo, &["reset", "-q", "--", p], &LITERAL)?;
    Ok(true)
}

enum Entry {
    Regular,
    Other,
    Missing,
}

/// `tree` 里 `p` 是普通文件（100644 / 100755）、别的东西、还是不存在。
fn regular_entry(repo: &str, tree: &str, p: &str) -> Result<Entry> {
    let out = run_git_env(repo, &["ls-tree", "-z", tree, "--", p], &LITERAL)?;
    // 形如 `<mode> <type> <oid>\t<path>\0`；路径要逐字相等，`p` 是目录前缀时 ls-tree 也会列出东西
    let hit = out
        .split('\0')
        .filter_map(|l| l.split_once('\t'))
        .find(|(_, path)| *path == p);
    Ok(match hit {
        None => Entry::Missing,
        Some((meta, _)) if meta.starts_with("100644 blob") || meta.starts_with("100755 blob") => {
            Entry::Regular
        }
        Some(_) => Entry::Other,
    })
}

/// stash 里有没有暂存过的改动：暂存的那一份（第二个父提交）与旧 HEAD（第一个父提交）的树不同。
pub fn had_staged(repo: &str, oid: &str) -> Result<bool> {
    let parents = stash_parents(repo, oid)?;
    let tree = |c: &str| run_git(repo, &["rev-parse", &format!("{c}^{{tree}}")]);
    Ok(tree(&parents[0])?.trim() != tree(&parents[1])?.trim())
}

/// 冲突都按跟进前的磁盘解决之后，把 apply 留在索引里的暂存退回新 HEAD。
///
/// 有冲突的 `stash apply` 不做干净放回时的「取消暂存」，合得上的文件全都停在暂存区里。跟进前
/// 没有暂存时（调用方用 [`had_staged`] 判断），索引就是新 HEAD，退回去正是跟进前的样子。
///
/// 新增的文件留在暂存区：干净放回时 git 也这样做（不然它们会变回未跟踪文件）。
pub fn unstage_applied(repo: &str) -> Result<()> {
    let staged = run_git(
        repo,
        &[
            "diff",
            "--cached",
            "--name-only",
            "-z",
            "--no-renames",
            "--diff-filter=a",
        ],
    )?;
    if staged.split('\0').all(str::is_empty) {
        return Ok(()); // 空 pathspec 是「全部」（§12.2），什么都没有就不调用
    }
    run_git_stdin_env(
        repo,
        &[
            "reset",
            "-q",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ],
        staged.as_bytes(),
        &LITERAL,
    )?;
    Ok(())
}

/// stash 的未跟踪树（第三个父提交）里，磁盘上已经被占住的路径，分成两类。
pub(crate) struct UntrackedClashes {
    /// 真撞名：apply 会半套写上去再失败，必须在 apply 之前拦下。
    pub collisions: Vec<String>,
    /// 计划 A17：stash、HEAD、磁盘三处是同一个 blob（见 [`is_same_file_everywhere`]），
    /// 可以先从磁盘拿掉再 apply（[`with_same_files_lifted`]）。
    pub same_file: Vec<String>,
}

/// 对 `untracked`（stash 的第三个父提交）里每个路径查磁盘，分出 [`UntrackedClashes`]。
///
/// ⚠️ 必须在 apply **之前**查：2026-09-25 实测，撞名时 git 先把已跟踪
/// 部分写上去、再在未跟踪上失败（退出 1、没有 `UU`）——半套 apply，而再
/// apply 一次又会撞上自己刚写下的改动。工具栏的 apply / pop 也走这里（第 99 号 issue）。
pub(crate) fn untracked_clashes(repo: &str, untracked: &str) -> Result<UntrackedClashes> {
    let out = run_git(repo, &["ls-tree", "-r", "--name-only", "-z", untracked])?;
    let mut clashes = UntrackedClashes {
        collisions: Vec::new(),
        same_file: Vec::new(),
    };
    for p in out.split('\0').filter(|p| !p.is_empty()) {
        // 祖先路径被非目录占着时，对 `p` 取元数据会报错，看起来像「不存在」——
        // 但 git 建不出那一级目录，照样半套 apply（PR #49 review 第三轮 #3，实测）
        if let Some(block) = blocking_ancestor(repo, p) {
            if !clashes.collisions.contains(&block) {
                clashes.collisions.push(block);
            }
            continue;
        }
        if Path::new(repo).join(p).symlink_metadata().is_err() {
            continue;
        }
        if is_same_file_everywhere(repo, untracked, p)? {
            clashes.same_file.push(p.to_string());
        } else {
            clashes.collisions.push(p.to_string());
        }
    }
    Ok(clashes)
}

/// 计划 A17：把三处同一个 blob 的文件先从磁盘拿掉，跑 `apply`，让它把同样的字节写回来。
/// 删的是 HEAD 里原样存着的内容，不是用户独有的数据。
///
/// `apply` 没把它们写回来（中途失败）时从 HEAD 取回：HEAD 里就是同一个 blob。
/// `p` 来自 ls-tree，不会是空 pathspec（§12.2）。
///
/// # 全拿掉或一个都不拿（第 75 号 issue，M2）
///
/// 拿到一半删不掉（被程序以 share=Read 占着，Unity 的方式）时，先把已经拿掉的从 HEAD 放回，
/// 再报错、不跑 `apply`：磁盘回到调用之前。原来直接 `?` 返回，前面几个文件就从磁盘上消失了。
/// 放回时逐个试、不在第一个失败处停下，没放回的在报错里点名。
pub(crate) fn with_same_files_lifted<T>(
    repo: &str,
    same_file: &[String],
    apply: impl FnOnce() -> Result<T>,
) -> Result<T> {
    for (i, p) in same_file.iter().enumerate() {
        if let Err(e) = std::fs::remove_file(Path::new(repo).join(p)) {
            let lifted = GitError::new(
                "stash_lift_failed",
                format!(
                    "放回改动之前要先从磁盘拿掉 `{p}`（它与 HEAD、备份里的是同一份内容），\
                     但删不掉，多半被程序占着。这次什么都没放回，stash 条目原样保留：关掉占着它的\
                     程序再试。系统原话：{e}"
                ),
            );
            return Err(with_put_back(
                lifted,
                put_back_lifted(repo, &same_file[..i]),
            ));
        }
    }
    let result = apply();
    let restored = put_back_lifted(repo, same_file);
    match result {
        Ok(v) => restored.map(|()| v),
        Err(e) => Err(with_put_back(e, restored)),
    }
}

/// 磁盘上不见了的从 HEAD 取回。逐个试，返回没取回的那几个组成的报错。
fn put_back_lifted(repo: &str, paths: &[String]) -> Result<()> {
    let mut failed = Vec::new();
    for p in paths {
        if Path::new(repo).join(p).symlink_metadata().is_ok() {
            continue;
        }
        if let Err(e) = run_git_env(repo, &["checkout", "HEAD", "--", p], &LITERAL) {
            failed.push(format!("{p}（{}）", e.message.trim()));
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    Err(GitError::new(
        "stash_lift_restore_failed",
        format!(
            "下面这些文件先从磁盘拿掉了，却没能放回。它们与 HEAD 里的内容相同，可以用 \
             `git checkout HEAD -- <路径>` 取回：\n{}",
            failed.join("\n")
        ),
    ))
}

/// 主报错之外，放回也失败了时把两件事一起告诉用户。
fn with_put_back(e: GitError, restored: Result<()>) -> GitError {
    match restored {
        Ok(()) => e,
        Err(r) => GitError::new(&e.code, format!("{}\n\n{}", e.message, r.message)),
    }
}

fn apply_plain(repo: &str, oid: &str) -> Result<RestoreOutcome> {
    match run_git(repo, &["stash", "apply", oid]) {
        Ok(_) => Ok(RestoreOutcome::Applied),
        Err(e) => {
            let files = unmerged_paths(repo)?;
            if files.is_empty() {
                Err(apply_failed(oid, &e))
            } else {
                Ok(RestoreOutcome::Conflicted { files })
            }
        }
    }
}

fn apply_failed(oid: &str, e: &GitError) -> GitError {
    GitError::new(
        "sync_stash_apply_failed",
        format!(
            "取回未提交改动失败了，而且不是冲突。stash 原样保留（{oid}）。git 原话：{}",
            e.message
        ),
    )
}

/// 见 [`restore_wip_keeping_index`]。
///
/// 能不能退回要看现场，不看 git 的报错文字（会随语言变）：工作区和索引都和 apply 之前一样，才是
/// 「什么都没写」。对不上就是没见过的失败形状，再 apply 会叠在半成品上，停下，stash 原样保留。
fn apply_keeping_index(repo: &str, oid: &str) -> Result<(RestoreOutcome, bool)> {
    let before = status_all(repo)?;
    let Err(e) = run_git(repo, &["stash", "apply", "--index", oid]) else {
        return Ok((RestoreOutcome::Applied, false));
    };
    let files = unmerged_paths(repo)?;
    if !files.is_empty() {
        return Ok((RestoreOutcome::Conflicted { files }, true));
    }
    if status_all(repo)? != before {
        return Err(apply_failed(oid, &e));
    }
    Ok((apply_plain(repo, oid)?, true))
}

/// stash 里暂存版本与磁盘版本不同的路径：暂存改过它（`^1` → `^2`），而 stash 自己的树（apply
/// 放回的工作区那一份）又不是暂存的那一份（Review 3 第 1 条）。
///
/// 不带 `--index` 的 apply 只放回工作区那一份。这些路径的暂存版本此后**只在 stash 里**，drop 掉
/// 就只剩悬空对象，gc 之后找不回来。暂存与磁盘相同的路径不在内：内容都在磁盘上，丢的只是
/// 「已暂存」的标记。
pub fn staged_only_paths(repo: &str, oid: &str) -> Result<Vec<String>> {
    let parents = stash_parents(repo, oid)?;
    let changed = |from: &str, to: &str| -> Result<BTreeSet<String>> {
        Ok(run_git(
            repo,
            &[
                "diff-tree",
                "-r",
                "-z",
                "--no-renames",
                "--name-only",
                from,
                to,
            ],
        )?
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect())
    };
    let staged = changed(&parents[0], &parents[1])?;
    let differs = changed(&parents[1], oid)?;
    Ok(staged.intersection(&differs).cloned().collect())
}

/// 工作区与索引的现状。未跟踪文件逐个列出：只写回一部分的半成品也要看得见。
fn status_all(repo: &str) -> Result<String> {
    run_git(
        repo,
        &["status", "--porcelain", "-z", "--untracked-files=all"],
    )
}

/// `p`（正斜杠、相对仓库根）的某一级祖先在磁盘上存在却不是目录时，返回那一级。
///
/// 符号链接也算挡路：git 不会穿过它写文件。
fn blocking_ancestor(repo: &str, p: &str) -> Option<String> {
    let parts: Vec<&str> = p.split('/').collect();
    for n in 1..parts.len() {
        let prefix = parts[..n].join("/");
        match Path::new(repo).join(&prefix).symlink_metadata() {
            Ok(m) if m.is_dir() => continue,
            Ok(_) => return Some(prefix),
            Err(_) => return None, // 这一级不存在，更深的也不会有东西挡着
        }
    }
    None
}

/// 计划 A17：stash 里的这个未跟踪文件，与磁盘上撞名的文件、HEAD 里的同名文件是
/// **同一个 blob**——它不是两份内容在抢一个路径，而是同一个文件出现了三次。
///
/// 实际场景：外部在项目根 `svn update` 带来了服务器新增的文件，git 视它为未跟踪，
/// S1 的 `-u` 把它收进 stash；基线跟上之后它又作为已跟踪文件回到磁盘
/// （2026-09-25 实测，`probe-ext-added.ps1`）。按 A3 一律拦下的话，只要同事新增过
/// 文件，每次接管都会停在 `StashBlocked`。工具栏 Stash 默认带 `-u` 之后，手动 pop
/// 也是同一个场景（第 99 号 issue 独立 review 第 1 条）。
///
/// 任何一处不同、HEAD 里没有它、或它不是普通文件，都按真撞名处理。
fn is_same_file_everywhere(repo: &str, untracked: &str, p: &str) -> Result<bool> {
    if !Path::new(repo).join(p).is_file() {
        return Ok(false);
    }
    let (code, head) = run_git_code(repo, &["rev-parse", "-q", "--verify", &format!("HEAD:{p}")])?;
    if code != 0 {
        return Ok(false);
    }
    let stash = run_git(
        repo,
        &["rev-parse", "--verify", &format!("{untracked}:{p}")],
    )?;
    // `--path` 让磁盘内容走与 `git add` 相同的过滤器（svn_baseline.rs 记过这个坑）
    let disk = run_git(repo, &["hash-object", &format!("--path={p}"), "--", p])?;
    Ok(head.trim() == stash.trim() && stash.trim() == disk.trim())
}

/// stash commit 的父提交列表。不是 stash 形状（少于两个父）就报错（§7.6.1 末）。
fn stash_parents(repo: &str, oid: &str) -> Result<Vec<String>> {
    let missing = || {
        GitError::new(
            "sync_stash_missing",
            format!(
                "记录里的 stash {oid} 找不到了，或者它不是一个 stash。\
                 不猜、不退回用 stash@{{0}}（§7.6.1）——请联系开发者。"
            ),
        )
    };
    let (code, out) = run_git_code(repo, &["rev-list", "--parents", "-n", "1", oid])?;
    if code != 0 {
        return Err(missing());
    }
    // 输出：`<oid> <p1> <p2> [<p3>]`
    let parents: Vec<String> = out.split_whitespace().skip(1).map(str::to_string).collect();
    if parents.len() < 2 {
        return Err(missing());
    }
    Ok(parents)
}

/// stash 栈从栈顶起的 OID，下标就是 `stash@{n}` 的 n；没有 stash 时为空。
pub fn stash_oids(repo: &str) -> Result<Vec<String>> {
    if read_stash_ref(repo)?.is_none() {
        return Ok(Vec::new()); // 没有 refs/stash 时 `log -g` 会以 128 失败
    }
    let out = run_git(repo, &["log", "-g", "--format=%H", "refs/stash"])?;
    Ok(out.lines().map(|l| l.trim().to_string()).collect())
}

/// `oid` 在 stash 栈里的位置（`stash@{n}` 的 n）；不在栈里返回 `None`。
pub fn stash_position(repo: &str, oid: &str) -> Result<Option<usize>> {
    Ok(stash_oids(repo)?.iter().position(|o| o == oid))
}

/// 按 OID drop 我们那一条，再删钉住的 ref。
pub fn drop_wip(repo: &str, opid: &str, oid: &str) -> Result<()> {
    let seen = stash_oids(repo)?;
    drop_wip_seen(repo, opid, oid, &seen)
}

/// [`drop_wip`] 的本体：按 `seen`（定位时读到的栈）里的位置 drop。
///
/// 单独暴露是为了让测试能造出「定位之后、drop 之前外部又压了一条」的现场：传一份过时的 `seen`
/// 进来，与真实竞态里 drop 时看到的位置错开是同一个形状。
///
/// # 丢错了怎么认（第 75 号 issue，M1）
///
/// 按 git 报出的那个 OID 认：不是我们的就是丢错了。`Dropped stash@{n} (<oid>)` 这句会随 git 的
/// 界面语言翻译（`builtin/stash.c` 里包在 `_()` 中），括号与前缀都不可靠，只取里面那个完整的
/// 十六进制 OID（[`dropped_oid`]）。只看「drop 之后我们那条还在不在」不够：我们那条在 drop 之前
/// 被外部 pop 掉时，删掉的是别人的，而我们那条照样不在了（独立 review 第 1 条）。认不出 OID 时
/// 才退回看结果。
///
/// 放回（`stash store`）失败照实报出来，并给出 OID 与手动放回的命令：原来吞掉这个失败，
/// 报错却说「已把误删的那条放回」，用户会以为别人的 WIP 还在栈里。
pub fn drop_wip_seen(repo: &str, opid: &str, oid: &str, seen: &[String]) -> Result<()> {
    if let Some(n) = seen.iter().position(|o| o == oid) {
        let out = run_git(repo, &["stash", "drop", &format!("stash@{{{n}}}")])?;
        match dropped_oid(&out) {
            // 删掉的正是我们那条。同一个 OID 被 `stash store` 过两次时栈里还剩一条，
            // 不能据此当成丢错（独立 review 第 1 条）
            Some(d) if d == oid => {}
            // 删掉的是别人的：我们那条在 drop 之前被外部 pop 掉、或被新压的一条挤开了
            Some(other) => return Err(put_back_wrongly_dropped(repo, Some(other))),
            // 输出里认不出 OID：只能看结果，我们那条还在就是丢错了
            None => {
                if stash_oids(repo)?.iter().any(|o| o == oid) {
                    return Err(put_back_wrongly_dropped(repo, None));
                }
            }
        }
    }
    unpin(repo, opid)
}

/// 丢错了一条之后把它放回去，返回给用户的报错。
fn put_back_wrongly_dropped(repo: &str, other: Option<String>) -> GitError {
    let raced = "删除 stash 的瞬间栈被外部改动了，删掉的是别的一条，本次同步的 stash 仍在。";
    let Some(other) = other else {
        return GitError::new(
            "sync_stash_drop_raced",
            format!(
                "{raced}git 没有说删掉的是哪一条，没法自动放回。那条提交还在对象库里，可以用 \
                 `git fsck --unreachable | findstr commit` 找回，再用 `git stash store <OID>` 放回。\
                 之后在横幅上点「继续」重试。"
            ),
        );
    };
    match run_git(
        repo,
        &["stash", "store", "-m", "mygitclient 误删后放回", &other],
    ) {
        Ok(_) => GitError::new(
            "sync_stash_drop_raced",
            format!("{raced}已把误删的那条（{other}）放回，请稍后在横幅上点「继续」重试。"),
        ),
        Err(e) => GitError::new(
            "sync_stash_drop_raced",
            format!(
                "{raced}把误删的那条放回去也失败了，它现在不在 stash 列表里。请在仓库目录下运行 \
                 `git stash store {other}` 放回，再在横幅上点「继续」重试。git 原话：{}",
                e.message.trim()
            ),
        ),
    }
}

/// `git stash drop` 输出里被删掉的那条的 OID：唯一一个完整长度（40 或 64 位）的十六进制串。
/// 认不出、或不止一个时返回 `None`，宁可不放回也不放错。
pub(crate) fn dropped_oid(out: &str) -> Option<String> {
    let mut hits = out
        .split(|c: char| !c.is_ascii_hexdigit())
        .filter(|t| t.len() == 40 || t.len() == 64);
    let first = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    Some(first.to_ascii_lowercase())
}

/// 删掉 `refs/mygitclient/sync/<opid>`；不存在也算成功。
pub fn unpin(repo: &str, opid: &str) -> Result<()> {
    let r = pin_ref(opid);
    let (code, _) = run_git_code(repo, &["rev-parse", "-q", "--verify", &r])?;
    if code == 0 {
        run_git(repo, &["update-ref", "-d", &r])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::dropped_oid;

    const OID: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn the_dropped_oid_is_read_whatever_the_language() {
        assert_eq!(
            dropped_oid(&format!("Dropped stash@{{1}} ({OID})\n")).as_deref(),
            Some(OID)
        );
        // 译文换掉前缀与括号（这里用全角括号举例），OID 照样认得出
        assert_eq!(
            dropped_oid(&format!("丢弃了 stash@{{1}}（{OID}）\n")).as_deref(),
            Some(OID)
        );
    }

    #[test]
    fn an_output_without_exactly_one_oid_is_not_guessed() {
        assert_eq!(dropped_oid("Dropped stash@{1}\n"), None);
        assert_eq!(dropped_oid(&format!("{OID} {OID}")), None, "两个就不猜");
        assert_eq!(
            dropped_oid(&format!("x{}y", &OID[..39])),
            None,
            "短一位不算"
        );
    }
}
