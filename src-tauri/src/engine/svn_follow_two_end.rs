//! 跟进冲突时的两端判定（档 1，设计 `docs/superpowers/specs/2026-12-14-follow-two-end-design.md`）。
//!
//! 逐个重放冲突了，而 F2 ① 没有线索（快照写漏、钩子失效）认不出「SVN 上是我更晚交的版本」时，换个角度
//! 看冲突文件 f：以分支自己的基线 `scope` 为合并基础，合并分支顶端 `tip` 与新基线 `NEW` 的 f。
//!
//! - `tip` 与 `NEW` 的条目相同；或者
//! - 合并干净、结果等于 `NEW`（分支在 f 上的净改动都在 SVN 上），并且通过位置守卫（[`guard_passes`]：
//!   SVN 版本和分支顶端不一样的地方，分支自己都没碰过）
//!
//! 就把分支上改过 f 的提交在 f 上换回父提交的内容（与 F2 ① 同一个机制），重放时直接取 `NEW` 的版本。
//!
//! 本模块只判定，不重放、不写任何东西（合并结果只在内存里比）。读不出、算不出一律按「不是档 1」处理：
//! 照旧冲突，和没有这一层时相同。

use crate::engine::svn_follow_disk::{line_checkable_blobs, merge_clean, touched_paths};
use crate::engine::svn_replay::{entries_at, ReplayCodes, ReplayCommit};
use crate::error::{GitError, Result};
use git2::{DiffOptions, Patch};
use std::collections::{BTreeMap, BTreeSet};

/// 树里一条路径的 (mode, blob)；不存在为 `None`。
type Entry = Option<(String, String)>;

/// 一条分支上档 1 的输入。
pub struct TwoEndBranch<'a> {
    pub scope: &'a str,
    pub tip: &'a str,
    pub new_base: &'a str,
    /// `scope..tip`，从旧到新、线性。
    pub commits: &'a [ReplayCommit],
    /// `commits` 里也在其他本地分支上的那一段的末尾下标（含）。`None` 是一个都没有。
    pub shared_upto: Option<usize>,
    pub codes: &'a ReplayCodes,
}

/// 冲突文件 `files` 里哪些是档 1，返回「提交 → 这个提交改过的档 1 文件」（只含改过的提交）。
///
/// 不是档 1 的（直接排除，不读内容）：
/// - 有 Local-Only 提交改过它：补丁进了 SVN 版本要由 F3 报出来，不能悄悄收掉；
/// - 有与其他本地分支共享的提交改过它：重放结果按提交跨分支共享，「净改动已在 SVN 上」只对这条分支成立
///   （2026-12-09 决策日志 T3 的独立 review）；
/// - 改过它的提交或其父提交里它不是普通文件：重放只能按文件换（`ReplayOpts::superseded`）；
/// - 分支上没有提交改过它（冲突来自别的形态，不归这里管）。
pub fn tier_one(
    repo: &str,
    b: &TwoEndBranch,
    files: &[String],
) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut cands: BTreeSet<String> = files.iter().cloned().collect();
    // 每个提交改过的候选，以及每个候选在各个改过它的提交里的条目（从旧到新）
    let mut touched: Vec<BTreeSet<String>> = Vec::with_capacity(b.commits.len());
    let mut steps: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
    for (i, c) in b.commits.iter().enumerate() {
        let [parent] = c.parents.as_slice() else {
            return Ok(BTreeMap::new());
        };
        let t = touched_paths(repo, parent, &c.oid, &cands)?;
        if c.local_only || b.shared_upto.is_some_and(|s| i <= s) {
            cands.retain(|p| !t.contains(p));
        } else if !t.is_empty() {
            let before = entries_at(repo, parent, &t, b.codes)?;
            let after = entries_at(repo, &c.oid, &t, b.codes)?;
            for p in &t {
                let (x, y) = (before.get(p), after.get(p));
                if !x.is_none_or(regular) || !y.is_none_or(regular) {
                    cands.remove(p);
                }
                steps.entry(p.clone()).or_default().push(y.cloned());
            }
        }
        touched.push(t);
    }
    cands.retain(|p| steps.contains_key(p));
    if cands.is_empty() {
        return Ok(BTreeMap::new());
    }
    let at_scope = entries_at(repo, b.scope, &cands, b.codes)?;
    let at_tip = entries_at(repo, b.tip, &cands, b.codes)?;
    let at_new = entries_at(repo, b.new_base, &cands, b.codes)?;
    let mut found = BTreeSet::new();
    for p in &cands {
        let ends = Ends {
            scope: at_scope.get(p).cloned(),
            tip: at_tip.get(p).cloned(),
            new: at_new.get(p).cloned(),
            steps: &steps[p],
        };
        // 一个文件判不了，不连累别的文件
        match judge(repo, &ends) {
            Ok(true) => {
                found.insert(p.clone());
            }
            Ok(false) => log::info!("两端判定：{p} 不是档 1，照旧冲突"),
            Err(e) => log::warn!("两端判定：{p} 判定时出错，照旧冲突：{}", e.message),
        }
    }
    Ok(b.commits
        .iter()
        .zip(touched)
        .filter(|(c, _)| !c.local_only)
        .map(|(c, t)| {
            let hit: BTreeSet<String> = t.intersection(&found).cloned().collect();
            (c.oid.clone(), hit)
        })
        .filter(|(_, t)| !t.is_empty())
        .collect())
}

fn regular(e: &(String, String)) -> bool {
    e.0 == "100644" || e.0 == "100755"
}

/// 一个文件的三个端点与分支上的各个版本。
struct Ends<'a> {
    scope: Entry,
    tip: Entry,
    new: Entry,
    /// 改过它的各个提交里它的条目，从旧到新；最后一个就是 `tip` 的。
    steps: &'a [Entry],
}

fn judge(repo: &str, e: &Ends) -> Result<bool> {
    // 条目相同：分支最后的样子就是 SVN 的，换不换只影响历史，不影响结果（二进制、删除也算）
    if e.tip == e.new {
        return Ok(true);
    }
    // 其余要逐行看：三端都在、都是普通文件、`tip` 与 `NEW` 的 mode 相同。分支自己新建的文件（`scope`
    // 里没有）不判：两边都是新增，合并基础是空文件，几乎总是冲突，不值得为它多一条路径
    let (Some(scope), Some(tip), Some(new)) = (&e.scope, &e.tip, &e.new) else {
        return Ok(false);
    };
    if !regular(scope) || !regular(tip) || !regular(new) || tip.0 != new.0 {
        return Ok(false);
    }
    if e.steps.last().map(|s| s.as_ref()) != Some(Some(tip)) {
        return Err(GitError::new(
            "svn_follow_two_end",
            "内部错误：分支上最后一个改过它的提交与分支顶端的版本不同",
        ));
    }
    // 中间版本里文件可能被删掉过（删了又加回来）：按空文件算
    let mut oids: Vec<&str> = vec![scope.1.as_str(), new.1.as_str()];
    oids.extend(e.steps.iter().flatten().map(|s| s.1.as_str()));
    let Some(blobs) = line_checkable_blobs(repo, &oids)? else {
        return Ok(false);
    };
    let by_oid: BTreeMap<&str, &[u8]> = oids
        .iter()
        .copied()
        .zip(blobs.iter().map(Vec::as_slice))
        .collect();
    let Some(merged) = merge_clean(repo, &new.1, &scope.1, &tip.1)? else {
        return Ok(false);
    };
    if merged.as_slice() != by_oid[new.1.as_str()] {
        return Ok(false);
    }
    let mut versions: Vec<&[u8]> = vec![by_oid[scope.1.as_str()]];
    versions.extend(
        e.steps
            .iter()
            .map(|s| s.as_ref().map_or(&b""[..], |s| by_oid[s.1.as_str()])),
    );
    guard_passes(&versions, by_oid[new.1.as_str()])
}

/// 位置守卫：`versions` 是分支在一个文件上的各个版本（`scope`、各个改过它的提交、最后一个即 `tip`），
/// `new` 是 SVN 的版本。`tip` → `new` 的每一处差异，所在位置都没被分支碰过时为 `true`。
///
/// 「碰过」：从 `scope` 开始，每行一个标记、每个行间隙一个标记，沿着各个版本逐个 `diff -U0`：没变的行
/// 与间隙带着标记走；改动块里的新行标为碰过，改动块两侧的间隙也标为碰过（纯删除因此在原处留下一个碰过的
/// 间隙：加了又删掉的那一行，在 `tip` 里已经不存在，blame 看不到，这里看得到）。
///
/// 到 `tip` 后，`tip` → `new` 的每个改动块：块内的行、块内与两侧的间隙、紧挨着的上一行与下一行，有一个碰过就
/// 不过。紧挨着也算：两边改动挨在一起时，git 的三方合并本来也按冲突算，守卫不比它更宽。
pub fn guard_passes(versions: &[&[u8]], new: &[u8]) -> Result<bool> {
    let Some((first, rest)) = versions.split_first() else {
        return Ok(true);
    };
    let mut marks = Marks::clean(line_count(first));
    let mut prev = *first;
    for v in rest {
        marks = marks.step(prev, v)?;
        prev = v;
    }
    for h in hunks(prev, new)? {
        let (from, to) = (h.old_start, h.old_start + h.old_lines);
        let lines = from.saturating_sub(1)..(to + 1).min(marks.lines.len());
        // 块内与两头的间隙都要看：多行的块会把中间删掉过一行留下的间隙整个盖住（独立 review 高危）
        if marks.gaps[from..=to].iter().any(|g| *g) || marks.lines[lines].iter().any(|t| *t) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 一个版本上每行、每个行间隙（`gaps[i]` 是第 `i` 行之前，`gaps[n]` 在最后一行之后）有没有被分支碰过。
struct Marks {
    lines: Vec<bool>,
    gaps: Vec<bool>,
}

impl Marks {
    fn clean(n: usize) -> Self {
        Self {
            lines: vec![false; n],
            gaps: vec![false; n + 1],
        }
    }

    /// `old` → `new` 之后的标记。
    fn step(&self, old: &[u8], new: &[u8]) -> Result<Self> {
        let n = line_count(new);
        let mut lines = Vec::with_capacity(n);
        let mut gaps = vec![false; n + 1];
        let mut oi = 0;
        let carry = |lines: &mut Vec<bool>, gaps: &mut [bool], upto: usize, oi: &mut usize| {
            while *oi < upto {
                gaps[lines.len()] |= self.gaps[*oi];
                lines.push(self.lines[*oi]);
                *oi += 1;
            }
        };
        for h in hunks(old, new)? {
            carry(&mut lines, &mut gaps, h.old_start, &mut oi);
            if lines.len() != h.new_start {
                return Err(misaligned());
            }
            gaps[h.new_start] = true;
            for _ in 0..h.new_lines {
                lines.push(true);
                gaps[lines.len()] = true;
            }
            oi += h.old_lines;
        }
        carry(&mut lines, &mut gaps, self.lines.len(), &mut oi);
        if lines.len() != n || oi != self.lines.len() {
            return Err(misaligned());
        }
        gaps[n] |= self.gaps[oi];
        Ok(Self { lines, gaps })
    }
}

fn misaligned() -> GitError {
    GitError::new("svn_follow_two_end", "内部错误：逐行比较的结果与行数对不上")
}

/// 一个改动块，0 基：旧版本里从 `old_start` 起的 `old_lines` 行换成新版本里从 `new_start` 起的
/// `new_lines` 行。纯插入时 `old_lines` 为 0、`old_start` 是插入点（插在第 `old_start` 行之前）。
struct Hunk {
    old_start: usize,
    old_lines: usize,
    new_start: usize,
    new_lines: usize,
}

/// `diff -U0`，相邻的块不合并（与 `svn_leak` 的 `spans` 同一套参数）。
fn hunks(old: &[u8], new: &[u8]) -> Result<Vec<Hunk>> {
    let mut opts = DiffOptions::new();
    opts.context_lines(0).interhunk_lines(0).force_text(true);
    let patch = Patch::from_buffers(old, None, new, None, Some(&mut opts))?;
    let mut out = Vec::with_capacity(patch.num_hunks());
    // libgit2 的块头与 `@@ -a,b +c,d @@` 相同：1 基；一侧为 0 行时，起点是它之前的那一行
    let zero_based = |start: u32, len: u32| {
        let s = start as usize;
        if len == 0 {
            s
        } else {
            s.saturating_sub(1)
        }
    };
    for i in 0..patch.num_hunks() {
        let (h, _) = patch.hunk(i)?;
        out.push(Hunk {
            old_start: zero_based(h.old_start(), h.old_lines()),
            old_lines: h.old_lines() as usize,
            new_start: zero_based(h.new_start(), h.new_lines()),
            new_lines: h.new_lines() as usize,
        });
    }
    Ok(out)
}

/// 与 libgit2 的行数一致：每个 LF 一行，最后一行没有 LF 也算一行。
fn line_count(b: &[u8]) -> usize {
    let n = b.iter().filter(|c| **c == b'\n').count();
    if b.last().is_some_and(|c| *c != b'\n') {
        n + 1
    } else {
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass(versions: &[&str], new: &str) -> bool {
        let v: Vec<&[u8]> = versions.iter().map(|s| s.as_bytes()).collect();
        guard_passes(&v, new.as_bytes()).unwrap()
    }

    const BASE: &str = "1\n2\n3\n4\n5\n6\n7\n8\n";

    #[test]
    fn a_colleague_change_far_from_my_lines_passes() {
        // S5：我改了第 1、8 行（中间版、最终版），同事改了第 4 行
        let mid = "1\n2\n3\n4\n5\n6\n7\nmid\n";
        let tip = "final\n2\n3\n4\n5\n6\n7\nfinal\n";
        let new = "final\n2\n3\nsvn\n5\n6\n7\nfinal\n";
        assert!(pass(&[BASE, mid, tip], new));
    }

    #[test]
    fn a_changed_then_reverted_line_blocks() {
        // S3 / S6：第 5 行改了又改回，SVN 上还是改过的样子
        let c1 = "1\n2\n3\n4\nx\n6\n7\n8\n";
        assert!(!pass(&[BASE, c1, BASE], "1\n2\n3\n4\nx\n6\n7\n8\n"));
        assert!(!pass(&[BASE, c1, BASE], "1\n2\n3\n4\nx\nsvn\n7\n8\n"));
    }

    #[test]
    fn an_added_then_deleted_line_blocks_a_change_next_to_it() {
        // S7：第 5 行后加了 X 又删掉；同事改了第 6 行。顶端与 scope 相同，只有间隙记得
        let c1 = "1\n2\n3\n4\n5\nX\n6\n7\n8\n";
        assert!(!pass(&[BASE, c1, BASE], "1\n2\n3\n4\n5\nX\nsvn\n7\n8\n"));
        // 同事改的是不挨着的第 8 行：只有 X 那一处在间隙上，照样拦（X 本身就是 SVN 有、分支删掉的）
        assert!(!pass(&[BASE, c1, BASE], "1\n2\n3\n4\n5\nX\n6\n7\nsvn\n"));
    }

    #[test]
    fn a_deletion_inside_a_multi_line_svn_hunk_blocks() {
        // 独立 review 高危：第 3、4 行之间加了 X 又删掉；同事把第 3、4 行都改了。tip → NEW 的改动块覆盖
        // 第 3–4 行，删掉 X 留下的间隙在块的**中间**，不在两头
        let c1 = "1\n2\n3\nX\n4\n5\n6\n7\n8\n";
        assert!(!pass(&[BASE, c1, BASE], "1\n2\n3s\nX\n4s\n5\n6\n7\n8\n"));
        // 同事把这两行换成只剩 X
        assert!(!pass(&[BASE, c1, BASE], "1\n2\nX\n5\n6\n7\n8\n"));
    }

    #[test]
    fn a_change_right_next_to_my_line_blocks() {
        // 紧挨着也算：我改了第 5 行（SVN 也是），同事改了第 6 行
        let tip = "1\n2\n3\n4\nmine\n6\n7\n8\n";
        assert!(!pass(&[BASE, tip], "1\n2\n3\n4\nmine\nsvn\n7\n8\n"));
        // 隔一行就不算
        assert!(pass(&[BASE, tip], "1\n2\n3\n4\nmine\n6\nsvn\n8\n"));
    }

    #[test]
    fn a_pure_insertion_by_svn_away_from_my_lines_passes() {
        let tip = "mine\n2\n3\n4\n5\n6\n7\n8\n";
        assert!(pass(
            &[BASE, tip],
            "mine\n2\n3\n4\n5\n6\n7\n8\nsvn1\nsvn2\n"
        ));
        assert!(pass(&[BASE, tip], "mine\n2\n3\nsvn\n4\n5\n6\n7\n8\n"));
        // 插在我改的那一行紧下面：碰到间隙
        assert!(!pass(&[BASE, tip], "mine\nsvn\n2\n3\n4\n5\n6\n7\n8\n"));
    }

    #[test]
    fn lines_shifted_by_earlier_edits_keep_their_marks() {
        // 前面的提交在开头插了三行，后面的提交改第 8 行：标记要跟着行号移动
        let c1 = "a\nb\nc\n1\n2\n3\n4\n5\n6\n7\n8\n";
        let c2 = "a\nb\nc\n1\n2\n3\n4\n5\n6\n7\nmine\n";
        // SVN 在原来的第 2 行（现在第 5 行）改了：没碰过
        assert!(pass(
            &[BASE, c1, c2],
            "a\nb\nc\n1\nsvn\n3\n4\n5\n6\n7\nmine\n"
        ));
        // SVN 改了原来的第 7 行（紧挨着 mine）：碰到
        assert!(!pass(
            &[BASE, c1, c2],
            "a\nb\nc\n1\n2\n3\n4\n5\n6\nsvn\nmine\n"
        ));
    }

    #[test]
    fn a_file_without_a_final_newline_is_counted_like_git() {
        let base = "1\n2\n3\n4";
        let tip = "mine\n2\n3\n4";
        assert!(pass(&[base, tip], "mine\n2\n3\nsvn"));
        assert!(!pass(&[base, tip], "mine\nsvn\n3\n4"));
    }

    #[test]
    fn identical_tip_and_svn_pass() {
        assert!(pass(&[BASE, "x\n"], "x\n"));
        assert!(pass(&[BASE], BASE));
    }

    #[test]
    fn line_count_matches_libgit2() {
        assert_eq!(line_count(b""), 0);
        assert_eq!(line_count(b"a"), 1);
        assert_eq!(line_count(b"a\n"), 1);
        assert_eq!(line_count(b"a\nb"), 2);
    }
}
