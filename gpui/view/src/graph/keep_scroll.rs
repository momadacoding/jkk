//! 刷新后让提交图停在原来的位置。
//!
//! 新提交加在上面，滚动位置只按像素保留的话，正在看的那几行会往下跑。

use super::GraphCommit;

/// 刷新后的滚动位置：原来在视口顶上的那个提交还在顶上，露出多少也不变。
///
/// 停在最上面时留在最上面，好看到新来的提交。顶上那个提交没了（amend、删分支）就按它下面
/// 最近的、还在的那个算；一个都不在时保持原值，由列表自己收到合法范围里。
pub fn kept_scroll<C: GraphCommit>(old: &[C], new: &[C], scroll_top: f32, row_height: f32) -> f32 {
    let ids = |list: &[C]| -> Vec<String> { list.iter().map(|c| c.id().to_string()).collect() };
    kept_scroll_of(&ids(old), &ids(new), scroll_top, row_height)
}

/// 同 [`kept_scroll`]，给别的列表用：每行给一个认得出它的键。
pub fn kept_scroll_of<K: Eq + std::hash::Hash>(
    old: &[K],
    new: &[K],
    scroll_top: f32,
    row_height: f32,
) -> f32 {
    if scroll_top <= 0. {
        return 0.;
    }
    let top = (scroll_top / row_height) as usize;
    let rows: std::collections::HashMap<&K, usize> =
        new.iter().enumerate().map(|(ix, k)| (k, ix)).collect();
    old.iter()
        .enumerate()
        .skip(top)
        .find_map(|(ix, k)| rows.get(k).map(|&now| (ix, now)))
        .map_or(scroll_top, |(before, now)| {
            (scroll_top + (now as f32 - before as f32) * row_height).max(0.)
        })
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{node, Node};
    use super::kept_scroll;

    fn list(ids: &str) -> Vec<Node> {
        ids.chars().map(|c| node(&c.to_string(), &[])).collect()
    }

    #[test]
    fn new_commits_above_do_not_move_what_is_on_screen() {
        // 顶上是 c，露出下半行
        assert_eq!(kept_scroll(&list("abcde"), &list("xyabcde"), 25., 10.), 45.);
    }

    #[test]
    fn at_the_very_top_it_stays_at_the_top() {
        assert_eq!(kept_scroll(&list("abc"), &list("xabc"), 0., 10.), 0.);
        // 回弹时会短暂为负
        assert_eq!(kept_scroll(&list("abc"), &list("xabc"), -3., 10.), 0.);
    }

    #[test]
    fn when_the_top_commit_is_gone_the_next_surviving_one_keeps_its_place() {
        // c 被改写成 z：d 原来在第 3 行，现在还在第 3 行
        assert_eq!(kept_scroll(&list("abcde"), &list("abzde"), 20., 10.), 20.);
        // b、c 都没了：d 从第 3 行到第 1 行
        assert_eq!(kept_scroll(&list("abcde"), &list("ade"), 20., 10.), 0.);
    }

    #[test]
    fn the_working_tree_row_is_matched_like_any_other() {
        use super::super::workdir::WORKDIR_ID;
        let graph = |ids: &str| {
            let mut rows = vec![node(WORKDIR_ID, &[])];
            rows.extend(list(ids));
            rows
        };
        // 滚过了伪行：停在原来的提交上
        assert_eq!(kept_scroll(&graph("abc"), &graph("xabc"), 10., 10.), 20.);
        // 伪行还露着一部分：它留在顶上，新提交出现在它下面
        assert_eq!(kept_scroll(&graph("abc"), &graph("xabc"), 5., 10.), 5.);
    }

    #[test]
    fn nothing_in_common_or_nothing_at_all_keeps_the_old_value() {
        assert_eq!(kept_scroll(&list("abc"), &list("xyz"), 20., 10.), 20.);
        assert_eq!(kept_scroll(&list("abc"), &list(""), 20., 10.), 20.);
        assert_eq!(kept_scroll(&list(""), &list("abc"), 20., 10.), 20.);
        // 滚过了末尾（列表刚变短、还没收回来）
        assert_eq!(kept_scroll(&list("abc"), &list("abc"), 500., 10.), 500.);
    }
}
