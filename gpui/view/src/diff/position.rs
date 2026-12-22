//! 切换开关后停在原来看的那一行。
//!
//! 重新准备 diff 会换掉控件的内容，滚动位置得自己接上。控件只肯说「旧版 / 新版一侧，视口顶上
//! 那行的行号」，而且那一侧在视口里没有行时给的是视口**上方**最后一行，所以要结合行的顺序判断
//! 真正在顶上的是哪一行。

use jkk_core::engine::diff::DiffHunk;

/// diff 里的一行（按显示顺序）在两侧的行号。删除的行没有新版行号，新增的行没有旧版行号。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub old: Option<u32>,
    pub new: Option<u32>,
}

pub fn rows(hunks: &[DiffHunk]) -> Vec<Row> {
    hunks
        .iter()
        .flat_map(|h| &h.lines)
        .map(|l| Row {
            old: l.old_lineno,
            new: l.new_lineno,
        })
        .collect()
}

/// 视口顶上的那一行。`old` / `new` 是控件报的两侧行号。已经在最上面时为 None。
pub fn top_row(rows: &[Row], old: Option<u32>, new: Option<u32>) -> Option<Row> {
    let find = |line: Option<u32>, side: fn(&Row) -> Option<u32>| {
        line.and_then(|line| rows.iter().position(|r| side(r) == Some(line)))
    };
    let (old, new) = (find(old, |r| r.old), find(new, |r| r.new));
    let top = match (old, new) {
        (Some(old), Some(new)) => {
            let (first, last) = (old.min(new), old.max(new));
            // 两行之间全是同一侧的行。和前一行同侧：视口从前一行开始，后一行是另一侧第一条看得见的；
            // 和后一行同侧：前一行在视口上方，视口从后一行开始
            let between = last.checked_sub(1).filter(|&i| i > first).map(|i| rows[i]);
            let first_side = if first == old {
                |r: Row| r.old
            } else {
                |r: Row| r.new
            };
            match between {
                Some(row) if first_side(row).is_none() => last,
                _ => first,
            }
        }
        (one, other) => one.or(other)?,
    };
    (top > 0).then(|| rows[top])
}

/// 重新准备之后该滚到哪一行：原来那一行，不在了就找同一侧行号最近的。
pub fn nearest(rows: &[Row], target: Row) -> Option<Row> {
    let by = |side: fn(&Row) -> Option<u32>| {
        let line = side(&target)?;
        rows.iter()
            .filter_map(|r| Some((side(r)?.abs_diff(line), *r)))
            .min_by_key(|(distance, _)| *distance)
            .map(|(_, r)| r)
    };
    by(|r| r.new).or_else(|| by(|r| r.old))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `' '` 上下文、`-` 删除、`+` 新增，行号从 1 起。
    fn layout(lines: &str) -> Vec<Row> {
        let (mut old, mut new) = (0, 0);
        lines
            .chars()
            .map(|c| {
                old += u32::from(c != '+');
                new += u32::from(c != '-');
                Row {
                    old: (c != '+').then_some(old),
                    new: (c != '-').then_some(new),
                }
            })
            .collect()
    }

    /// 控件的 `top_visible_line`：视口里那一侧的第一行，没有就取视口上方最后一行。
    fn reported(
        rows: &[Row],
        top: usize,
        height: usize,
        side: fn(&Row) -> Option<u32>,
    ) -> Option<u32> {
        let end = rows.len().min(top + height);
        rows[top..end]
            .iter()
            .find_map(side)
            .or_else(|| rows[..top].iter().rev().find_map(side))
    }

    #[test]
    fn the_top_row_is_found_wherever_the_viewport_is() {
        for lines in [
            "   -+   ",
            "  ----------++++++++++  ",
            "----------",
            "++++++++++",
            "----------++++++++++",
            "  ++++++++  --------  -+-+",
        ] {
            let rows = layout(lines);
            for height in [1, 3, 5, 50] {
                for top in 0..rows.len() {
                    let old = reported(&rows, top, height, |r| r.old);
                    let new = reported(&rows, top, height, |r| r.new);
                    let expected = (top > 0).then(|| rows[top]);
                    let found = top_row(&rows, old, new);
                    // 两侧报的行紧挨着时分不出是哪一行，差一行可以接受
                    let near = top.checked_sub(1).map(|i| rows[i]);
                    assert!(
                        found == expected || found == near || (found.is_none() && top == 1),
                        "{lines:?} 从第 {top} 行看 {height} 行：{found:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_deleted_file_keeps_its_place() {
        let rows = layout("----------");
        assert_eq!(top_row(&rows, Some(7), None), Some(rows[6]));
        assert_eq!(nearest(&rows, rows[6]), Some(rows[6]));
    }

    #[test]
    fn a_line_that_is_gone_falls_back_to_the_closest_one() {
        let full = layout("          -+          ");
        let narrow = &full[8..14];
        // 第 2 行收窄后没有了，最近的是留下的第一行
        assert_eq!(nearest(narrow, full[1]), Some(narrow[0]));
        assert_eq!(nearest(narrow, full[21]), Some(narrow[5]));
        assert_eq!(nearest(&[], full[1]), None);
        // 看着删除的行，新内容里那一侧一行都没有：没有可对的
        assert_eq!(nearest(&layout("+++"), full[10]), None);
    }

    #[test]
    fn nothing_reported_or_already_at_the_top_stays_at_the_top() {
        let rows = layout(" -+ ");
        assert_eq!(top_row(&rows, None, None), None);
        assert_eq!(top_row(&rows, Some(1), Some(1)), None);
        assert_eq!(top_row(&[], Some(1), Some(1)), None);
    }
}
