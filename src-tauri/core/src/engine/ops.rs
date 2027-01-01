//! 工作区文件操作。
//!
//! 这段逻辑原本直接写在 `commands/ops.rs` 的命令函数里。下沉到 engine 是为了
//! 让 `vcs::GitBackend` 能调用它——命令层往后只做分发，不放业务逻辑。

use crate::engine::git_cli::{cmdline_batches, run_git, run_git_code, run_git_paths};
use crate::error::{GitError, Result};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// 同 [`path_set`]，但 `paths` 按命令行长度分批接在 `args` 后面，各批结果取并集。
///
/// 只给只读探测用（理由见 `git_cli::cmdline_batches`）。空 `paths` 是零批、得到空集，
/// 不会跑出一条不带 pathspec 的命令——那条命令列的是整个仓库。任一批失败整体失败，
/// 理由同 [`path_set`]。
fn path_set_batched(path: &str, args: &[&str], paths: &[&str]) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    for batch in cmdline_batches(paths) {
        let mut full: Vec<&str> = args.to_vec();
        full.extend(batch);
        out.extend(path_set(path, &full)?);
    }
    Ok(out)
}

/// 跑一条会输出 NUL 分隔路径列表的 git 命令，收成集合。
///
/// 失败**原样抛出**。这里曾经把任何失败都当成空集，而空集会直接改变下面的
/// 分类结果——见 [`head_is_unborn`] 里记的那次数据丢失。
fn path_set(path: &str, args: &[&str]) -> Result<HashSet<String>> {
    Ok(run_git(path, args)?
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect())
}

/// HEAD 是否还没有指向任何提交（`git init` 之后、第一次 commit 之前）。
///
/// `ls-tree HEAD` 失败有好几种原因，而在 `staged` 分支下把「读不出来」当成
/// 「HEAD 里什么都没有」会让文件被 `git rm -f` 删掉。所以判定必须**正向**：
/// HEAD 是个 symbolic ref，且它指向的那个分支 ref **确实不存在**。
///
/// 判定分两关，**两关都必须正向通过**才算 unborn；任何一关说不清都返回
/// 「不是 unborn」或直接抛出，让上层去走抛出路径。
///
/// 2026-09-13 在临时 fixture 上逐形态实测：
///
/// | 形态 | `symbolic-ref --quiet HEAD` | `show-ref --verify --quiet` | 结论 |
/// |---|---|---|---|
/// | 仓库还没有任何提交（ref 文件不存在） | 0 | **1** | unborn |
/// | 分支 ref 指向不存在的 OID | 0 | **128** `bad ref` | 抛出 |
/// | 分支 ref 内容不是合法 OID | **128** `No such ref: HEAD` | 走不到 | 抛出 |
/// | ref 在 packed-refs 里（松散文件不存在） | 0 | **0** | 非 unborn |
/// | detached HEAD | **1** | 走不到 | 非 unborn |
///
/// 第二行是第二关必须看**退出码**而不是「有没有失败」的全部理由：只看成败会把
/// 它当成 unborn，而此时 `git rm -f` 照样退出 0 并删掉文件（实测）。
///
/// 第三行和第五行都落在第一关的 `code != 0`，但含义相反——一个是「HEAD 读不出来」
/// （必须抛出），一个是「HEAD 指着某个提交」（本来就不是 unborn）。两者都返回
/// `Ok(false)`，因为 `Ok(false)` 的语义是「**不能确认是 unborn**」，而不是
/// 「确认不是 unborn」。上层拿到 false 就会抛出原始探测错误，两种情况都安全。
/// 这一点是有意设计，不是碰巧：第三行若被当成 unborn，暂存内容会被 `git rm -f`
/// 连同文件一起删掉。回归测试
/// `staged_discard_stops_instead_of_deleting_when_the_branch_ref_is_malformed`
/// 锁住的就是这个结果。
///
/// 不能用 `for-each-ref` 判 ref 是否存在：它按路径前缀匹配。HEAD 指向
/// `refs/heads/svn`（spec D10 的基线分支名）而仓库里有 `refs/heads/svn/base` 时，
/// 它会吐出后者，把真 unborn 误判成「ref 存在」。`show-ref --verify` 是精确匹配。
fn head_is_unborn(path: &str) -> Result<bool> {
    // 第一关：HEAD 必须是个能读出来的 symbolic ref。
    // 非零有两种含义（detached HEAD = 1，HEAD 读不出来 = 128），这里一律返回
    // false —— 见上表第三、五行，`Ok(false)` 表示「不能确认是 unborn」。
    let (code, head_ref) = run_git_code(path, &["symbolic-ref", "--quiet", "HEAD"])?;
    if code != 0 {
        return Ok(false);
    }
    let head_ref = head_ref.trim();
    if head_ref.is_empty() {
        return Ok(false);
    }

    // 第二关：那个分支 ref 必须**确实不存在**（退出码 1），不是「查它出了错」
    let (code, _) = run_git_code(path, &["show-ref", "--verify", "--quiet", head_ref])?;
    match code {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(GitError::new(
            "git_cli",
            format!("git show-ref --verify {head_ref} 退出码 {other}，分支 ref 可能已损坏"),
        )),
    }
}

/// 组装一条把「已经做了什么、还没做什么」说清楚的错误。
///
/// discard 的三个阶段**都不可回滚**——`git checkout` 抹掉的工作区内容没有任何
/// 副本可以取回，`git rm -f` 和删文件同理。所以这里能补救的不是撤销，而是让用户
/// 知道仓库停在哪：只把底层那条 git stderr 抛上去的话，界面上看不出前面的恢复
/// 是否已经生效、剩下的文件还在不在。
///
/// `uncertain` 是失败那一步自己的路径列表。git 对多路径是可能部分成功的
/// （恢复了 a、卡在 b），客户端无从知道分界在哪，所以如实说「可能已部分处理」，
/// 不假装精确。逐文件执行的删除阶段没有这个问题，那里 `uncertain` 为空。
fn partial_failure(
    stage: &str,
    cause: &str,
    done: &[&str],
    uncertain: &[&str],
    skipped: &[&str],
) -> GitError {
    let list = |items: &[&str]| {
        if items.is_empty() {
            "（无）".to_string()
        } else {
            items.join("、")
        }
    };
    let mut message = format!(
        "丢弃在「{stage}」这一步失败，已停止，后面的步骤没有执行。\n原因：{cause}\n已完成：{}",
        list(done)
    );
    if !uncertain.is_empty() {
        message.push_str(&format!(
            "\n可能已部分处理（git 未说明卡在哪个文件）：{}",
            list(uncertain)
        ));
    }
    message.push_str(&format!("\n未处理：{}", list(skipped)));
    GitError::new("discard_partial", message)
}

/// 一次丢弃会对每个文件做什么。确认框和 [`discard`] 共用同一份，框里写的才是真会发生的。
#[derive(Serialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiscardPlan {
    /// 恢复成 HEAD（Staged）或暂存区（Unstaged）里的版本
    pub restore: Vec<String>,
    /// 从暂存区和磁盘一起删掉，git 里没有可以恢复的版本
    pub remove: Vec<String>,
    /// 未跟踪，直接从磁盘删掉
    pub unlink: Vec<String>,
    /// 丢弃 Staged 时，`restore` 里磁盘内容和暂存区不一样的那些（包括已经不在暂存区的）：
    /// 磁盘上的内容会被覆盖，git 里没有副本
    pub overwritten: Vec<String>,
}

/// 丢弃会不会动到没被选中的东西。`git checkout` 会为了写回一个文件，不声不响地清掉挡路的
/// 目录或文件；Git for Windows 还会顺着目录联接，删到、写到仓库外面去，而且退出码是 0
/// （实测 2026-12-24，git 2.51.2.windows.1）。有这种情形就整批拒绝。
fn refuse_collateral(
    repo: &git2::Repository,
    root: &Path,
    plan: &DiscardPlan,
    index: &HashMap<String, Vec<IndexFile>>,
    staged: bool,
) -> Result<()> {
    let refuse = |why: String| {
        let why = format!("没有丢弃任何文件。{why}");
        Err(GitError::new("discard_blocked", why))
    };
    let same_name = |p: &str| index.get(&p.to_lowercase()).map_or(&[][..], Vec::as_slice);

    // 大小写不敏感的磁盘上是同一个文件：恢复一个名字，会盖掉另一个名字的内容
    if repo.config()?.get_bool("core.ignorecase").unwrap_or(false) {
        for p in &plan.restore {
            if let Some(other) = same_name(p).iter().find(|f| f.path != *p) {
                return refuse(format!(
                    "「{p}」和「{}」只有大小写不同，在磁盘上是同一个文件，恢复一个会覆盖另一个。先 Unstage，再处理。",
                    other.path
                ));
            }
        }
    }

    // 一个目录下常有成千上万个文件，查过的上级目录不再查
    let mut checked: HashSet<&Path> = HashSet::new();
    let restore = plan.restore.iter().map(|p| (p, staged));
    let remove = plan.remove.iter().map(|p| (p, false));
    for (p, from_head) in restore.chain(remove) {
        let target = root.join(p);
        if links_to_directory(&target) {
            return refuse(format!(
                "「{p}」现在是一个目录链接，丢弃会删掉它指向的目录里的文件。先把链接移走，再丢弃。"
            ));
        }
        let is_dir = std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir());
        // 空目录让开没有损失；读不出来的当成有东西
        let occupied =
            is_dir && std::fs::read_dir(&target).map_or(true, |mut d| d.next().is_some());
        // 子模块本来就是目录，git 不会清它。只看要恢复的那一版：另一版是文件的话，目录照样会被清掉
        let submodule = || {
            if from_head {
                submodule_in_head(repo, p)
            } else {
                same_name(p).iter().any(|f| f.path == *p && f.submodule)
            }
        };
        if occupied && !submodule() {
            return refuse(format!(
                "「{p}」原来是文件，现在是一个有内容的目录，丢弃会删掉整个目录。先把目录移走，再丢弃。"
            ));
        }
        for dir in Path::new(p).ancestors().skip(1) {
            if dir.as_os_str().is_empty() || !checked.insert(dir) {
                break;
            }
            let full = root.join(dir);
            if links_to_directory(&full) {
                return refuse(format!(
                    "「{p}」的上级目录「{}」是一个目录链接，丢弃会改到它指向的目录里的文件。",
                    dir.display()
                ));
            }
            if std::fs::metadata(&full).is_ok_and(|m| !m.is_dir()) {
                return refuse(format!(
                    "「{p}」需要目录「{}」，但那里现在是一个文件，会被删掉。先把它移走，再丢弃。",
                    dir.display()
                ));
            }
        }
    }
    Ok(())
}

/// 指向目录的符号链接或 Windows 目录联接。标准库把两种都认作 symlink，此时 `is_dir()` 是 false。
fn links_to_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
        && std::fs::metadata(path).is_ok_and(|m| m.is_dir())
}

fn submodule_in_head(repo: &git2::Repository, path: &str) -> bool {
    repo.head()
        .and_then(|h| h.peel_to_tree())
        .and_then(|t| t.get_path(Path::new(path)))
        .is_ok_and(|e| e.kind() == Some(git2::ObjectType::Commit))
}

struct IndexFile {
    path: String,
    /// `git add -N`：暂存区里只有名字，没有内容
    intent_to_add: bool,
    submodule: bool,
}

/// 暂存区里的文件，按小写路径归组。不用 libgit2 的按路径查找：它在大小写不敏感的仓库里
/// 会把两个名字当成一个。
fn index_files(repo: &git2::Repository) -> Result<HashMap<String, Vec<IndexFile>>> {
    let mut out: HashMap<String, Vec<IndexFile>> = HashMap::new();
    for entry in repo.index()?.iter() {
        let path = String::from_utf8_lossy(&entry.path).to_string();
        out.entry(path.to_lowercase()).or_default().push(IndexFile {
            intent_to_add: entry.flags_extended
                & git2::IndexEntryExtendedFlag::INTENT_TO_ADD.bits()
                != 0,
            submodule: entry.mode == 0o160000,
            path,
        });
    }
    Ok(out)
}

/// 算出丢弃会做什么，只读。规则见 [`discard`]。
///
/// 会连带删掉没被选中的东西时返回 `discard_blocked`。
pub fn discard_plan(path: &str, paths: &[String], staged: bool) -> Result<DiscardPlan> {
    let mut plan = DiscardPlan::default();
    // 空 pathspec 会被 git 当成「全部」
    if paths.is_empty() {
        return Ok(plan);
    }

    // 失败原样抛出：`ls-files --others` 在空仓库里也是退出 0（实测），它没有
    // 「失败即空集」的合法情形。真失败了还往下走，等于拿一个空集去做分类。
    // 下面每条带路径的命令都加 `--literal-pathspecs`：`--` 之后的路径 git 仍按 glob 匹配，
    // 丢弃 `f[1].txt` 会连带 checkout / rm 掉用户没选中的 `f1.txt`，而这一步不可逆
    // （实测 2026-11-04：f1.txt 未暂存的改动被抹掉，`rm -f` 路径下整个文件被删）。
    // 两条探测都是只读的，按命令行长度分批跑再合并（`path_set_batched`）；后面的两条 git
    // 写命令（checkout、rm）不能拆批，路径走 stdin（`run_git_paths`）。未跟踪文件直接从磁盘删，
    // 不经过 git，也不是原子的。一次几百个路径拼进一条命令行会撞上
    // Windows 的长度上限（`tests/long_pathspec.rs`）
    let all: Vec<&str> = paths.iter().map(String::as_str).collect();
    let untracked = path_set_batched(
        path,
        &[
            "--literal-pathspecs",
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
        ],
        &all,
    )?;

    // `staged == false` 时下面的判断被 `staged &&` 短路，in_head 根本用不到。
    // 那就别跑这条命令——少一次进程，也少一个能出错的面。
    let in_head = if staged {
        let head_probe = [
            "--literal-pathspecs",
            "ls-tree",
            "-r",
            "HEAD",
            "--name-only",
            "-z",
            "--",
        ];
        match path_set_batched(path, &head_probe, &all) {
            Ok(set) => set,
            // 只有「仓库还没有任何提交」这一种失败是合法的，其余必须抛出。
            // 判不清也算抛出——这里的默认值会直接决定文件是被恢复还是被删掉。
            Err(probe_err) => match head_is_unborn(path) {
                Ok(true) => HashSet::new(),
                Ok(false) => return Err(probe_err),
                // 两条线索都留下：ls-tree 说了症状，show-ref 才指出病根
                // （`not a tree object` 对用户毫无信息量，`bad ref <name>` 有）
                Err(ref_err) => {
                    return Err(GitError::new(
                        "git_cli",
                        format!("{}\n{}", probe_err.message.trim_end(), ref_err.message),
                    ))
                }
            },
        }
    } else {
        HashSet::new()
    };

    // 暂存之后又改过的。界面上的列表可能还没刷新，不能靠它。不用 `git diff`：它关不掉写回
    // index（`--no-optional-locks` 对它没用，实测 2027-01-01，git 2.51.2），监听会当成一次变化；
    // 它还会进子模块，子模块坏了就整条失败
    let edited = if staged {
        let probe = [
            "--no-optional-locks",
            "--literal-pathspecs",
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=no",
            "--ignore-submodules=all",
            "--",
        ];
        // 每条是 `XY 路径`，Y 是工作区相对暂存区
        path_set_batched(path, &probe, &all)?
            .iter()
            .filter(|line| line.as_bytes().get(1).is_some_and(|y| *y != b' '))
            .filter_map(|line| line.get(3..).map(str::to_string))
            .collect()
    } else {
        HashSet::new()
    };

    let repo = git2::Repository::open(path)?;
    let index = index_files(&repo)?;
    let indexed = |p: &String| {
        let same_name = index.get(&p.to_lowercase())?;
        same_name.iter().find(|f| f.path == *p)
    };
    let root = Path::new(path);
    for p in paths {
        let entry = indexed(p);
        if staged && in_head.contains(p) {
            // `git rm --cached` 之后磁盘上的文件也算未跟踪，但 HEAD 里有它：
            // 要的是恢复，不是删掉
            // 目录不算：空的没有内容，有内容的要么是子模块，要么下面会拒绝
            let on_disk = std::fs::symlink_metadata(root.join(p)).is_ok_and(|m| !m.is_dir());
            if on_disk && (entry.is_none() || edited.contains(p)) {
                plan.overwritten.push(p.clone());
            }
            plan.restore.push(p.clone());
        } else if untracked.contains(p) {
            plan.unlink.push(p.clone());
        } else if staged || entry.is_some_and(|f| f.intent_to_add) {
            // `git add -N` 的文件暂存区里是空的，checkout 会把它清空并报成功
            plan.remove.push(p.clone());
        } else {
            plan.restore.push(p.clone());
        }
    }
    refuse_collateral(&repo, root, &plan, &index, staged)?;
    Ok(plan)
}

/// 丢弃改动。
///
/// 三类文件走三条完全不同的路，混在一次多选里是常态：
///
/// - **未跟踪**：git 里没有任何副本，只能直接删文件。这一步不可逆，界面必须先确认。
/// - **git 里没有内容可恢复、但已进暂存区**（新加的文件、`git add -N`）：`git rm -f`
///   同时从索引和磁盘去掉。
/// - **其余**：`git checkout` 恢复。
///
/// `staged` 决定恢复到哪一层：Unstaged 区的 Discard 只回退「工作区相对暂存区」的
/// 部分（`git checkout --`），把已暂存的改动一起抹掉是 Staged 区的语义
/// （`git checkout HEAD --`）。
pub fn discard(path: &str, paths: &[String], staged: bool) -> Result<()> {
    // 空 pathspec 会被 git 当成「全部」，那就成了一次误伤整个仓库的 discard
    if paths.is_empty() {
        return Ok(());
    }
    let plan = discard_plan(path, paths, staged)?;
    let restore: Vec<&str> = plan.restore.iter().map(String::as_str).collect();
    let remove: Vec<&str> = plan.remove.iter().map(String::as_str).collect();
    let unlink: Vec<&str> = plan.unlink.iter().map(String::as_str).collect();

    // 三个阶段作用在互不相交的路径集上，但**顺序是有意的**：可逆性从高到低，
    // 最不可逆的「直接删文件」放最后。任一步失败就立刻停下，不再往下做更不可逆
    // 的事——代价是用户要再点一次，换来的是出错之后不会继续产生新的不可逆后果。
    // 回滚在这里不存在，所以失败时唯一能补的是 partial_failure 那份交代。
    let mut done: Vec<&str> = Vec::new();

    if !restore.is_empty() {
        let mut args: Vec<&str> = vec!["--literal-pathspecs", "checkout"];
        if staged {
            args.push("HEAD");
        }
        if let Err(err) = run_git_paths(path, &args, &restore) {
            let mut skipped = remove.clone();
            skipped.extend(unlink.iter().copied());
            return Err(partial_failure(
                "恢复文件内容",
                &err.message,
                &done,
                &restore,
                &skipped,
            ));
        }
        done.extend(restore.iter().copied());
    }

    if !remove.is_empty() {
        if let Err(err) = run_git_paths(path, &["--literal-pathspecs", "rm", "-f"], &remove) {
            return Err(partial_failure(
                "移出暂存区并删除",
                &err.message,
                &done,
                &remove,
                &unlink,
            ));
        }
        done.extend(remove.iter().copied());
    }

    // 直接删而不是 `git clean -f`：pathspec 稍有偏差就会波及没被选中的文件，
    // 而这一步不可逆
    let root = Path::new(path);
    for (i, rel) in unlink.iter().enumerate() {
        let target = root.join(rel);
        let result = if target.is_dir() {
            std::fs::remove_dir_all(&target)
        } else {
            std::fs::remove_file(&target)
        };
        if let Err(err) = result {
            // 已经不在了就当成功——用户要的就是它消失
            if err.kind() == std::io::ErrorKind::NotFound {
                done.push(rel);
                continue;
            }
            // 这一阶段是逐个文件做的，所以能精确说出卡在哪个文件上，
            // 不需要 uncertain 那一栏
            return Err(partial_failure(
                &format!("删除未跟踪文件「{rel}」"),
                &err.to_string(),
                &done,
                &[],
                &unlink[i..],
            ));
        }
        done.push(rel);
    }

    Ok(())
}
