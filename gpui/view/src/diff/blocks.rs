//! diff 里能单独暂存 / 取消暂存的一块块。

use jkk_core::engine::diff::DiffHunk;

use super::eol::rehunk;

/// 「整个文件」时按几行上下文分块，同 git 的默认值。
const FULL_FILE_CONTEXT: usize = 3;

/// 一块改动和它的按钮放哪儿。
#[derive(Debug, Clone)]
pub struct Block {
    pub hunk: DiffHunk,
    /// 块的第一行，按钮靠它定位
    pub at: Anchor,
    /// 上面就是 `@@` 那一行，按钮放上去；不是的话放在第一行自己上
    pub titled: bool,
}

/// 一行在旧版还是新版里的行号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    Old(u32),
    New(u32),
}

/// `hunks` 是正显示的那些。只有两侧都有的文件才分块：新增、删除、冲突的文件只能整个操作。
///
/// 「整个文件」把所有改动显示成一个 hunk，这时按改动的远近再分，不然一点就是全部。
pub fn blocks(status: &str, hunks: &[DiffHunk], full_file: bool) -> Vec<Block> {
    if status != "modified" {
        return Vec::new();
    }
    let block = |hunk: DiffHunk, titled: bool| {
        let first = hunk.lines.first()?;
        let at = match (first.old_lineno, first.new_lineno) {
            (_, Some(n)) => Anchor::New(n),
            (Some(n), None) => Anchor::Old(n),
            (None, None) => return None,
        };
        Some(Block { hunk, at, titled })
    };
    if !full_file {
        return hunks
            .iter()
            .filter_map(|h| block(h.clone(), true))
            .collect();
    }
    hunks
        .iter()
        .flat_map(|h| {
            let first = h.lines.first().map(|l| (l.old_lineno, l.new_lineno));
            rehunk(h, &h.lines, FULL_FILE_CONTEXT)
                .into_iter()
                .filter_map(move |part| {
                    let start = part.lines.first().map(|l| (l.old_lineno, l.new_lineno));
                    block(part, start == first)
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jkk_core::engine::diff::DiffLine;

    /// 每个字符一行：空格、`-`、`+`。
    fn hunk(origins: &str) -> DiffHunk {
        let (mut old, mut new) = (0, 0);
        let lines = origins
            .chars()
            .map(|origin| {
                old += u32::from(origin != '+');
                new += u32::from(origin != '-');
                DiffLine {
                    origin,
                    content: String::new(),
                    old_lineno: (origin != '+').then_some(old),
                    new_lineno: (origin != '-').then_some(new),
                }
            })
            .collect();
        DiffHunk {
            old_start: 1,
            new_start: 1,
            header: "@@ -1 +1 @@".into(),
            lines,
        }
    }

    fn shape(blocks: &[Block]) -> Vec<(String, Anchor, bool)> {
        blocks
            .iter()
            .map(|b| {
                let origins = b.hunk.lines.iter().map(|l| l.origin).collect();
                (origins, b.at, b.titled)
            })
            .collect()
    }

    #[test]
    fn each_shown_hunk_is_a_block() {
        let found = blocks("modified", &[hunk(" -+ "), hunk("-+")], false);
        assert_eq!(
            shape(&found),
            [
                (" -+ ".into(), Anchor::New(1), true),
                ("-+".into(), Anchor::Old(1), true),
            ]
        );
    }

    #[test]
    fn a_whole_file_is_split_by_distance() {
        // 第一处改动在开头，块的上面就是 `@@`；第二处隔得远，自成一块
        let found = blocks("modified", &[hunk("-+          +     ")], true);
        assert_eq!(
            shape(&found),
            [
                ("-+   ".into(), Anchor::Old(1), true),
                ("   +   ".into(), Anchor::New(9), false),
            ]
        );
        // 挨得近的不拆
        assert_eq!(blocks("modified", &[hunk("-+      +")], true).len(), 1);
    }

    #[test]
    fn files_that_only_have_one_side_have_no_blocks() {
        for status in ["added", "deleted", "conflicted", "renamed"] {
            assert!(blocks(status, &[hunk("+")], false).is_empty(), "{status}");
        }
    }
}
