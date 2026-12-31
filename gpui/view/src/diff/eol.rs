//! 「忽略换行符」：把只差行尾 `\r` 的一删一增配成上下文行，再按上下文行数重新切 hunk。
//! 对应 `src/engine/diffEol.ts`（测试对应 `tests/vitest/diffEol.test.ts`），为什么不交给
//! libgit2 做也写在那里。

use jkk_core::engine::diff::{DiffHunk, DiffLine};

/// 一块里改动太多时放弃重比、原样显示：Myers 的耗时和内存随改动数平方增长。
const MAX_EDITS: usize = 500;

/// 去掉行尾的一个 `\r`。
fn strip_cr(content: &str) -> &str {
    content.strip_suffix('\r').unwrap_or(content)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

/// Myers 差分（带回溯）。两端相同的部分先剥掉，整文件换行符的情形基本在这一步就做完了。
/// 改动数超过 `max_edits` 返回 None。
fn diff_sequences(a: &[&str], b: &[&str], max_edits: usize) -> Option<Vec<Op>> {
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (ra, rb) = (&a[pre..], &b[pre..]);
    let suf = ra
        .iter()
        .rev()
        .zip(rb.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (ma, mb) = (&ra[..ra.len() - suf], &rb[..rb.len() - suf]);
    let mid = myers(ma, mb, max_edits)?;
    let mut ops: Vec<Op> = (0..pre).map(|i| Op::Equal(i, i)).collect();
    ops.extend(mid.into_iter().map(|op| match op {
        Op::Equal(x, y) => Op::Equal(x + pre, y + pre),
        Op::Delete(x) => Op::Delete(x + pre),
        Op::Insert(y) => Op::Insert(y + pre),
    }));
    ops.extend((0..suf).map(|i| Op::Equal(a.len() - suf + i, b.len() - suf + i)));
    Some(ops)
}

/// 第 `d` 步、对角线 `k` 是从上方（插入）来的，还是从左边（删除）来的。
fn from_above(v: &[usize], at: usize, k: isize, d: isize) -> bool {
    k == -d || (k != d && v[at - 1] < v[at + 1])
}

fn myers(a: &[&str], b: &[&str], max_edits: usize) -> Option<Vec<Op>> {
    let limit = (a.len() + b.len()).min(max_edits);
    let off = limit as isize + 1;
    let mut v = vec![0usize; 2 * limit + 3];
    let mut trace = Vec::new();
    for d in 0..=limit as isize {
        trace.push(v.clone());
        for k in (-d..=d).step_by(2) {
            let at = (off + k) as usize;
            let mut x = if from_above(&v, at, k, d) {
                v[at + 1]
            } else {
                v[at - 1] + 1
            };
            // 走出上边界的对角线没有意义，但仍要占位，后面的步数会读它
            let Ok(mut y) = usize::try_from(x as isize - k) else {
                v[at] = x;
                continue;
            };
            while x < a.len() && y < b.len() && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            v[at] = x;
            if x >= a.len() && y >= b.len() {
                return Some(backtrack(&trace, a.len(), b.len(), off));
            }
        }
    }
    None
}

fn backtrack(trace: &[Vec<usize>], n: usize, m: usize, off: isize) -> Vec<Op> {
    let mut ops = Vec::new();
    let (mut x, mut y) = (n as isize, m as isize);
    for (d, v) in trace.iter().enumerate().rev() {
        let d = d as isize;
        let k = x - y;
        let above = from_above(v, (off + k) as usize, k, d);
        let prev_k = if above { k + 1 } else { k - 1 };
        let prev_x = v[(off + prev_k) as usize] as isize;
        let prev_y = prev_x - prev_k;
        while x > prev_x.max(0) && y > prev_y.max(0) {
            ops.push(Op::Equal(x as usize - 1, y as usize - 1));
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            ops.push(if above {
                Op::Insert(y as usize - 1)
            } else {
                Op::Delete(x as usize - 1)
            });
        }
        x = prev_x;
        y = prev_y;
    }
    ops.reverse();
    ops
}

/// 还没落进结果的一段改动。git 的习惯是每段先删后增。
#[derive(Default)]
struct Pending {
    dels: Vec<DiffLine>,
    adds: Vec<DiffLine>,
}

impl Pending {
    fn flush(&mut self, out: &mut Vec<DiffLine>) {
        out.append(&mut self.dels);
        out.append(&mut self.adds);
    }
}

/// 一块连续的删除 / 新增按去掉 `\r` 之后的内容重新配对，结果接到 `out` 后面。返回有没有配上的。
fn realign_block(block: &mut Pending, out: &mut Vec<DiffLine>) -> bool {
    // 只删或只增的一块没有可配的，直接放过去
    if block.dels.is_empty() || block.adds.is_empty() {
        block.flush(out);
        return false;
    }
    let dels: Vec<&str> = block.dels.iter().map(|l| strip_cr(&l.content)).collect();
    let adds: Vec<&str> = block.adds.iter().map(|l| strip_cr(&l.content)).collect();
    let Some(ops) = diff_sequences(&dels, &adds, MAX_EDITS) else {
        block.flush(out);
        return false;
    };
    let mut matched = false;
    let mut pending = Pending::default();
    for op in ops {
        match op {
            Op::Delete(a) => pending.dels.push(block.dels[a].clone()),
            Op::Insert(b) => pending.adds.push(block.adds[b].clone()),
            Op::Equal(a, b) => {
                let (del, add) = (&block.dels[a], &block.adds[b]);
                if del.content == add.content {
                    // 原样就相同的一对不是换行符改动，多半是文件末尾补上或去掉了换行：照样显示
                    pending.dels.push(del.clone());
                    pending.adds.push(add.clone());
                } else {
                    pending.flush(out);
                    matched = true;
                    out.push(DiffLine {
                        origin: ' ',
                        content: add.content.clone(),
                        old_lineno: del.old_lineno,
                        new_lineno: add.new_lineno,
                    });
                }
            }
        }
    }
    pending.flush(out);
    block.dels.clear();
    block.adds.clear();
    matched
}

/// 一个 hunk 重新配对后的行；一处都没配上时为 None。
fn realign_hunk(lines: &[DiffLine]) -> Option<Vec<DiffLine>> {
    let mut out = Vec::with_capacity(lines.len());
    let mut block = Pending::default();
    let mut matched = false;
    for line in lines {
        match line.origin {
            '-' => block.dels.push(line.clone()),
            '+' => block.adds.push(line.clone()),
            _ => {
                matched |= realign_block(&mut block, &mut out);
                out.push(line.clone());
            }
        }
    }
    matched |= realign_block(&mut block, &mut out);
    matched.then_some(out)
}

/// 按上下文行数重新切：改动前后各留 `context` 行，两段上下文挨上或重叠就并成一个 hunk（同 git）。
pub(super) fn rehunk(src: &DiffHunk, lines: &[DiffLine], context: usize) -> Vec<DiffHunk> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (i, _) in lines.iter().enumerate().filter(|(_, l)| l.origin != ' ') {
        let from = i.saturating_sub(context);
        let to = i.saturating_add(1).saturating_add(context).min(lines.len());
        match spans.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => spans.push((from, to)),
        }
    }
    spans
        .into_iter()
        .map(|(from, to)| slice_hunk(src, lines, from, to))
        .collect()
}

fn slice_hunk(src: &DiffHunk, lines: &[DiffLine], from: usize, to: usize) -> DiffHunk {
    let part = &lines[from..to];
    // 起始行号取这一段里第一个有该侧行号的行；一个都没有（纯新增、上下文为 0）时按 git 的写法，
    // 用前一行的行号
    let start = |number: fn(&DiffLine) -> Option<u32>, fallback: u32| {
        part.iter()
            .find_map(number)
            .or_else(|| lines[..from].iter().rev().find_map(number))
            .unwrap_or_else(|| fallback.saturating_sub(1))
    };
    let old_start = start(|l| l.old_lineno, src.old_start);
    let new_start = start(|l| l.new_lineno, src.new_start);
    let old_count = part.iter().filter(|l| l.old_lineno.is_some()).count();
    let new_count = part.iter().filter(|l| l.new_lineno.is_some()).count();
    // 函数名只对原 hunk 开头那一段成立
    let section = if from == 0 { section(&src.header) } else { "" };
    DiffHunk {
        old_start,
        new_start,
        header: format!(
            "@@ -{} +{} @@{section}",
            range(old_start, old_count),
            range(new_start, new_count)
        ),
        lines: part.to_vec(),
    }
}

fn range(start: u32, count: usize) -> String {
    if count == 1 {
        start.to_string()
    } else {
        format!("{start},{count}")
    }
}

/// hunk 头第二个 `@@` 后面的函数名那一段（含前导空格）；没有时为空。
pub fn section(header: &str) -> &str {
    header
        .strip_prefix("@@ ")
        .and_then(|rest| rest.split_once(" @@"))
        .map(|(_, section)| section.trim_end_matches(['\r', '\n']))
        .unwrap_or("")
}

/// 把只差换行符的改动藏起来。`context` 是当前的上下文行数。
///
/// 返回新的 hunk，以及有没有藏掉东西：整个文件都只是换行符改动时，界面据此说明为什么是空的。
pub fn ignore_eol_changes(hunks: &[DiffHunk], context: usize) -> (Vec<DiffHunk>, bool) {
    let mut out = Vec::with_capacity(hunks.len());
    let mut hidden = false;
    for hunk in hunks {
        match realign_hunk(&hunk.lines) {
            None => out.push(hunk.clone()),
            Some(lines) => {
                hidden = true;
                out.extend(rehunk(hunk, &lines, context));
            }
        }
    }
    (out, hidden)
}

/// 增删行数，与 diff 面板同一口径：开着忽略换行符时，只差行尾 `\r` 的那几对不算。
/// 返回（新增，删除）。
pub fn count_changes(hunks: &[DiffHunk], ignore_eol: bool) -> (usize, usize) {
    let mut counts = (0, 0);
    for hunk in hunks {
        let realigned = ignore_eol.then(|| realign_hunk(&hunk.lines)).flatten();
        for line in realigned.as_ref().unwrap_or(&hunk.lines) {
            match line.origin {
                '+' => counts.0 += 1,
                '-' => counts.1 += 1,
                _ => {}
            }
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 引擎的 diff 类型没有 `PartialEq`，按 Debug 输出比，不为测试改引擎。
    fn assert_same<T: std::fmt::Debug>(actual: T, expected: T) {
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
    }

    fn line(origin: char, content: &str, old: Option<u32>, new: Option<u32>) -> DiffLine {
        DiffLine {
            origin,
            content: content.to_string(),
            old_lineno: old,
            new_lineno: new,
        }
    }
    fn ctx(c: &str, o: u32, n: u32) -> DiffLine {
        line(' ', c, Some(o), Some(n))
    }
    fn del(c: &str, o: u32) -> DiffLine {
        line('-', c, Some(o), None)
    }
    fn add(c: &str, n: u32) -> DiffLine {
        line('+', c, None, Some(n))
    }
    fn hunk(header: &str, lines: Vec<DiffLine>) -> DiffHunk {
        DiffHunk {
            old_start: 1,
            new_start: 1,
            header: header.to_string(),
            lines,
        }
    }

    /// libgit2 的真实形态：LF → CRLF 时整块先删后增，新版每行带 `\r`。
    fn crlf_hunk(n: u32, changed: &[u32]) -> DiffHunk {
        let mut lines: Vec<_> = (1..=n).map(|i| del(&format!("line {i}"), i)).collect();
        lines.extend((1..=n).map(|i| {
            let mark = if changed.contains(&i) { " changed" } else { "" };
            add(&format!("line {i}{mark}\r"), i)
        }));
        hunk(&format!("@@ -1,{n} +1,{n} @@ fn main"), lines)
    }

    fn view(hunks: &[DiffHunk]) -> Vec<(String, String)> {
        hunks
            .iter()
            .map(|h| {
                let lines = h
                    .lines
                    .iter()
                    .map(|l| format!("{}{}\n", l.origin, l.content));
                (h.header.clone(), lines.collect())
            })
            .collect()
    }

    #[test]
    fn sequences_rebuild_both_sides_with_the_fewest_edits() {
        let cases: [(&[&str], &[&str], usize); 6] = [
            (&[], &[], 0),
            (&[], &["x"], 1),
            (&["x"], &[], 1),
            (&["a", "b"], &["a", "b"], 0),
            (&["a", "b", "c", "d", "e"], &["a", "x", "c", "e", "f"], 4),
            (
                &["a", "b", "c", "a", "b", "b", "a"],
                &["c", "b", "a", "b", "a", "c"],
                5,
            ),
        ];
        for (a, b, edits) in cases {
            let ops = diff_sequences(a, b, MAX_EDITS).unwrap_or_default();
            let (mut ra, mut rb, mut changed) = (Vec::new(), Vec::new(), 0);
            for op in ops {
                match op {
                    Op::Equal(x, y) => {
                        assert_eq!(a[x], b[y]);
                        ra.push(a[x]);
                        rb.push(b[y]);
                    }
                    Op::Delete(x) => {
                        ra.push(a[x]);
                        changed += 1;
                    }
                    Op::Insert(y) => {
                        rb.push(b[y]);
                        changed += 1;
                    }
                }
            }
            assert_eq!((ra.as_slice(), rb.as_slice(), changed), (a, b, edits));
        }
    }

    #[test]
    fn too_many_edits_give_up_but_equal_ends_do_not_count() {
        let owned: Vec<String> = (0..10_000).map(|i| format!("line {i}")).collect();
        let a: Vec<&str> = owned.iter().map(String::as_str).collect();
        let mut b = a.clone();
        b[5000] = "changed";
        let ops = diff_sequences(&a, &b, 5).unwrap_or_default();
        let edits = ops.iter().filter(|o| !matches!(o, Op::Equal(..))).count();
        assert_eq!(edits, 2);
        assert_eq!(diff_sequences(&a[..20], &a[100..120], 10), None);
    }

    #[test]
    fn a_file_that_only_switched_line_endings_has_nothing_left() {
        assert_same(ignore_eol_changes(&[crlf_hunk(5, &[])], 3), (vec![], true));
        // 反方向
        let back = hunk(
            "@@ -1,2 +1,2 @@",
            vec![del("a\r", 1), del("b\r", 2), add("a", 1), add("b", 2)],
        );
        assert_same(ignore_eol_changes(&[back], 3), (vec![], true));
    }

    #[test]
    fn a_real_change_inside_keeps_its_context() {
        let (hunks, hidden) = ignore_eol_changes(&[crlf_hunk(20, &[10])], 3);
        assert!(hidden);
        assert_eq!(hunks.len(), 1);
        let h = &hunks[0];
        assert_eq!(h.header, "@@ -7,7 +7,7 @@");
        assert_eq!((h.old_start, h.new_start), (7, 7));
        // 配上的上下文行两个行号都有
        assert_same(&h.lines[0], &ctx("line 7\r", 7, 7));
        assert_same(&h.lines[3], &del("line 10", 10));
        assert_same(&h.lines[4], &add("line 10 changed\r", 10));
        assert_eq!(h.lines.len(), 8);
    }

    #[test]
    fn hunks_are_cut_again_by_the_context_setting() {
        let h = [crlf_hunk(30, &[5, 9, 26])];
        let headers = |context| -> Vec<String> {
            let (hunks, _) = ignore_eol_changes(&h, context);
            hunks.into_iter().map(|h| h.header).collect()
        };
        assert_eq!(headers(2), ["@@ -3,9 +3,9 @@", "@@ -24,5 +24,5 @@"]);
        assert_eq!(headers(0).len(), 3);
        // 整个文件：不切，从头开始所以函数名也留着
        assert_eq!(headers(usize::MAX), ["@@ -1,30 +1,30 @@ fn main"]);
    }

    #[test]
    fn changes_that_are_not_line_endings_stay_as_they_are() {
        let untouched = [
            hunk("@@ x", vec![ctx("a", 1, 1), del("b", 2), add("c", 2)]),
            // 行尾空格
            hunk("@@ x", vec![del("a", 1), add("a ", 1)]),
            // 文件末尾补上换行：两边行内容一模一样
            hunk("@@ x", vec![ctx("a", 1, 1), del("b", 2), add("b", 2)]),
        ];
        for h in untouched {
            assert_same(
                ignore_eol_changes(std::slice::from_ref(&h), 3),
                (vec![h], false),
            );
        }
        assert_same(ignore_eol_changes(&[], 3), (vec![], false));
    }

    #[test]
    fn a_missing_final_newline_shows_even_next_to_hidden_lines() {
        let h = hunk(
            "@@ -1,2 +1,2 @@",
            vec![del("a", 1), del("b", 2), add("a\r", 1), add("b", 2)],
        );
        let (hunks, hidden) = ignore_eol_changes(&[h], 3);
        assert!(hidden);
        assert_eq!(
            view(&hunks),
            [("@@ -1,2 +1,2 @@".into(), " a\r\n-b\n+b\n".into())]
        );
    }

    #[test]
    fn a_pure_insertion_without_context_starts_after_the_previous_line() {
        let h = hunk(
            "@@ -1,2 +1,3 @@",
            vec![
                del("a", 1),
                del("b", 2),
                add("a\r", 1),
                add("new\r", 2),
                add("b\r", 3),
            ],
        );
        let (hunks, _) = ignore_eol_changes(&[h], 0);
        assert_eq!(view(&hunks), [("@@ -1,0 +2 @@".into(), "+new\r\n".into())]);
    }

    #[test]
    fn counts_follow_the_setting() {
        let h = [crlf_hunk(2000, &[6])];
        assert_eq!(count_changes(&h, true), (1, 1));
        assert_eq!(count_changes(&h, false), (2000, 2000));
        // 几个 hunk 加在一起
        let two = [crlf_hunk(3, &[1]), crlf_hunk(3, &[2, 3])];
        assert_eq!(count_changes(&two, true), (3, 3));
        assert_eq!(count_changes(&[], true), (0, 0));
    }
}
