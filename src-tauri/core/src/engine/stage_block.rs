//! 只暂存或取消暂存文件里的一块。
//!
//! 界面把它正显示的那一块（[`DiffHunk`]）原样交回来，这里照着它拼出新的暂存内容。**只动看得见的
//! 改动**：开着「忽略空白」「忽略换行符」时，藏起来的那些行在块里是上下文，保持暂存区里的样子，
//! 之后仍算没暂存。
//!
//! # 为什么不用 `git apply --cached`
//!
//! 显示用的行丢了三样东西：行尾有没有换行、不是 UTF-8 的字节、藏起来的改动。照它写补丁会写错内容，
//! 而且不一定报错。所以块只用来说「哪几行」，内容一律按行号从两侧原文里取原始字节。
//!
//! # 核对
//!
//! 从显示到点下去之间文件可能又变了。界面读 diff 之前先记下两侧是哪一份（[`sides`]），动手前再算
//! 一遍，不是同一份就什么都不做。只比块里的几行不够：纯新增的块在要改的那一侧没有行可比，同一块
//! 点两次会加两遍（2027-01-01 独立 review 实测）。

use crate::engine::diff::{DiffHunk, DiffLine};
use crate::engine::git_cli::{run_git_env, run_git_stdin, run_git_stdin_env};
use crate::engine::svn_baseline::TempIndex;
use crate::error::{GitError, Result};
use git2::{IndexEntryExtendedFlag, Oid, Repository};
use std::path::Path;

/// 暂存区里一个普通文件的条目。
#[derive(Clone, Copy, PartialEq, Eq)]
struct Entry {
    mode: u32,
    id: Oid,
}

/// 显示一个文件的 diff 时，两侧各是哪一份内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sides {
    old: Oid,
    new: Oid,
}

/// 超过这么大的不提供按块操作：每次显示都要把整个文件读一遍算哈希。
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// 现在两侧各是哪一份。要在读 diff **之前**调：之后才变的，动手时会发现对不上。
///
/// `staged`：HEAD 对比暂存区；否则是暂存区对比磁盘，磁盘那侧是原始字节的哈希，不套过滤器。
pub fn sides(root: &str, path: &str, staged: bool) -> Result<Sides> {
    let repo = Repository::open(root)?;
    let index = entry(&repo.index()?, path)?.id;
    if staged {
        let head = repo.head()?.peel_to_tree()?;
        return Ok(Sides {
            old: head.get_path(Path::new(path))?.id(),
            new: index,
        });
    }
    let file = repo.workdir().ok_or_else(|| unsupported(path))?.join(path);
    if std::fs::metadata(&file)?.len() > MAX_BYTES {
        return Err(unsupported(path));
    }
    Ok(Sides {
        old: index,
        new: Oid::hash_object(git2::ObjectType::Blob, &std::fs::read(&file)?)?,
    })
}

fn check(root: &str, path: &str, staged: bool, seen: &Sides) -> Result<()> {
    if sides(root, path, staged)? == *seen {
        Ok(())
    } else {
        Err(changed())
    }
}

fn changed() -> GitError {
    GitError::new(
        "block_changed",
        "这个文件刚刚又变了，什么都没做。请再点一次",
    )
}

/// 两侧都没变，块里的行却和要存的内容对不上：存进去之前会被过滤器改写。
fn converted() -> GitError {
    GitError::new(
        "block_converted",
        "这个文件存进 git 之前会被转换（比如用了 LFS），不能只操作一块，请整个文件一起操作",
    )
}

fn unsupported(path: &str) -> GitError {
    GitError::new(
        "block_unsupported",
        format!("{path} 不能只操作一块，请整个文件一起操作"),
    )
}

fn entry(index: &git2::Index, path: &str) -> Result<Entry> {
    match index.get_path(Path::new(path), 0) {
        // 稀疏检出时标着「磁盘上没有」的，重写条目会丢掉这个标志
        Some(e)
            if matches!(e.mode, 0o100_644 | 0o100_755)
                && e.flags_extended & IndexEntryExtendedFlag::SKIP_WORKTREE.bits() == 0 =>
        {
            Ok(Entry {
                mode: e.mode,
                id: e.id,
            })
        }
        _ => Err(unsupported(path)),
    }
}

fn blob(repo: &Repository, id: Oid) -> Result<Vec<u8>> {
    Ok(repo.find_blob(id)?.content().to_vec())
}

/// `git add` 这个文件会存进去的内容。
///
/// 真的在一份只有它的临时暂存区上 `git add`：换行符转换要看暂存区里现有的那一版，
/// `hash-object --path` 不看，存出来的会和整个文件暂存时不一样。
fn as_added(root: &str, repo: &Repository, path: &str, now: Entry) -> Result<Vec<u8>> {
    let temp = TempIndex::empty(root)?;
    let file = temp.abs_path()?;
    let env = [("GIT_INDEX_FILE", file.as_str())];
    let known = index_info(now, path);
    run_git_stdin_env(root, &["update-index", "-z", "--index-info"], &known, &env)?;
    run_git_env(root, &["--literal-pathspecs", "add", "--", path], &env)?;
    let added = entry(&git2::Index::open(Path::new(&file))?, path)?;
    blob(repo, added.id)
}

/// `git update-index -z --index-info` 的一条。
fn index_info(entry: Entry, path: &str) -> Vec<u8> {
    format!("{:o} {}\t{path}\0", entry.mode, entry.id).into_bytes()
}

/// 把这一块放进暂存区，别的改动留在外面。
pub fn stage(root: &str, path: &str, block: &DiffHunk, seen: &Sides) -> Result<()> {
    check(root, path, false, seen)?;
    let repo = Repository::open(root)?;
    let now = entry(&repo.index()?, path)?;
    let old = blob(&repo, now.id)?;
    let new = as_added(root, &repo, path, now)?;
    write(root, &repo, path, now, &splice(&old, &new, block, true)?)
}

/// 把这一块移出暂存区，别的已暂存的留着。工作区的文件不动。
pub fn unstage(root: &str, path: &str, block: &DiffHunk, seen: &Sides) -> Result<()> {
    check(root, path, true, seen)?;
    let repo = Repository::open(root)?;
    let now = entry(&repo.index()?, path)?;
    let new = blob(&repo, now.id)?;
    let head = repo.head()?.peel_to_tree()?;
    let old = blob(&repo, head.get_path(Path::new(path))?.id())?;
    write(root, &repo, path, now, &splice(&old, &new, block, false)?)
}

fn write(root: &str, repo: &Repository, path: &str, was: Entry, content: &[u8]) -> Result<()> {
    // 不带路径就不套过滤器：`content` 已经是要存的样子
    let id = run_git_stdin(root, &["hash-object", "-w", "--stdin"], content)?;
    let next = Entry {
        id: Oid::from_str(id.trim())?,
        ..was
    };
    let mut index = repo.index()?;
    index.read(false)?;
    if entry(&index, path)? != was {
        return Err(changed());
    }
    let info = index_info(next, path);
    run_git_stdin(root, &["update-index", "-z", "--index-info"], &info)?;
    Ok(())
}

/// 按 `block` 把 `old` 往 `new` 改一块（`forward`），或把 `new` 往 `old` 退一块。别处不动。
fn splice(old: &[u8], new: &[u8], block: &DiffHunk, forward: bool) -> Result<Vec<u8>> {
    let (old, new) = (split(old), split(new));
    let old_at = place(block, |l| l.old_lineno, block.old_start)?;
    let new_at = place(block, |l| l.new_lineno, block.new_start)?;
    let mut middle = Vec::new();
    for line in &block.lines {
        let old_line = side(line.old_lineno, &old)?;
        let new_line = side(line.new_lineno, &new)?;
        let (there, kept) = match line.origin {
            '-' => (old_line, !forward),
            '+' => (new_line, forward),
            // 藏起来的改动两侧不同，显示的是其中一侧；留在要改的那一侧
            _ => (if forward { old_line } else { new_line }, true),
        };
        let there = there.ok_or_else(converted)?;
        let same = |l: Option<&[u8]>| l.is_some_and(|l| shown(l) == line.content);
        if !(same(old_line) || same(new_line)) {
            return Err(converted());
        }
        if kept {
            middle.push(there);
        }
    }
    let ((from, len), base) = if forward {
        (old_at, &old)
    } else {
        (new_at, &new)
    };
    let before = base.get(..from).ok_or_else(converted)?;
    let after = base.get(from + len..).ok_or_else(converted)?;
    Ok(join(before.iter().chain(&middle).chain(after)))
}

/// 这一块在一侧占的位置：前面有几行、自己几行。行号要连着，不连说明不是一块完整的改动。
fn place(
    block: &DiffHunk,
    number: impl Fn(&DiffLine) -> Option<u32>,
    start: u32,
) -> Result<(usize, usize)> {
    let mut numbers = block.lines.iter().filter_map(number);
    let Some(first) = numbers.next() else {
        // 这一侧一行都没有时，git 写的是它前面那一行的行号
        return Ok((start as usize, 0));
    };
    let mut last = first;
    for n in numbers {
        if n != last + 1 {
            return Err(converted());
        }
        last = n;
    }
    let from = first.checked_sub(1).ok_or_else(converted)?;
    Ok((from as usize, (last - from) as usize))
}

/// 每行带着自己的换行符；最后一行可能没有。
fn split(content: &[u8]) -> Vec<&[u8]> {
    content.split_inclusive(|b| *b == b'\n').collect()
}

fn side<'a>(number: Option<u32>, lines: &[&'a [u8]]) -> Result<Option<&'a [u8]>> {
    let Some(n) = number else { return Ok(None) };
    let line = (n as usize).checked_sub(1).and_then(|i| lines.get(i));
    line.copied().map(Some).ok_or_else(converted)
}

/// 界面上这一行的内容，取法与 `diff::diff_to_data` 相同。
fn shown(line: &[u8]) -> &str {
    std::str::from_utf8(line)
        .unwrap_or("")
        .trim_end_matches('\n')
}

fn join<'a>(lines: impl Iterator<Item = &'a &'a [u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    for line in lines {
        // 原来在文件末尾、没有换行的一行，后面又接了东西：不补就会和下一行连成一行
        if out.last().is_some_and(|b| *b != b'\n') {
            out.push(b'\n');
        }
        out.extend_from_slice(line);
    }
    out
}
