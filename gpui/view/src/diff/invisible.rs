//! 「显示空格、制表符和行尾 CR」。
//!
//! 控件只画它收到的文本，所以把符号直接写进文本里，复制时再还原（`Marks::restore`）。
//! 为了还原得回来，符号取这个文件里没出现过的字符。

use jkk_core::engine::diff::DiffHunk;

/// 候选符号，前面的优先。空格不用 `·`（U+00B7）打头：Unicode 分词把它当词内字符，
/// 整行会被当成一个词，行内改动就标不准了。
const SPACE: [char; 4] = ['∙', '·', '•', '˙'];
const TAB: [char; 4] = ['→', '»', '›', '►'];
const CR: [char; 4] = ['␍', '¶', '◄', '¤'];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marks {
    space: char,
    tab: char,
    cr: char,
}

impl Marks {
    pub fn for_hunks(hunks: &[DiffHunk]) -> Self {
        let used = |c: char| {
            hunks
                .iter()
                .flat_map(|h| &h.lines)
                .any(|l| l.content.contains(c))
        };
        // 候选全都出现过就用第一个：画出来仍然对，只是复制时源文件里的那个字符也会被还原掉
        let pick = |options: [char; 4]| {
            options
                .into_iter()
                .find(|&c| !used(c))
                .unwrap_or(options[0])
        };
        Marks {
            space: pick(SPACE),
            tab: pick(TAB),
            cr: pick(CR),
        }
    }

    /// 给一行（不含 `\n`）标上符号，列的位置不变。行尾 `\r` 本身留着，两侧只差换行符时内容仍然不同。
    pub fn apply(&self, line: &str) -> String {
        let (body, cr) = match line.strip_suffix('\r') {
            Some(body) => (body, true),
            None => (line, false),
        };
        let mut out = String::with_capacity(line.len() * 2);
        // 与控件画制表符的算法相同：每个字符算一列，制表位 4 列
        let mut column = 0;
        for c in body.chars() {
            match c {
                ' ' => out.push(self.space),
                '\t' => {
                    out.push(self.tab);
                    // 符号自己占一列。制表符本来就只有一列宽时不能再写，否则后面整体右移一格制表位
                    if column % 4 != 3 {
                        out.push('\t');
                    }
                    column += 3 - column % 4;
                }
                _ => out.push(c),
            }
            column += 1;
        }
        if cr {
            out.push(self.cr);
            out.push('\r');
        }
        out
    }

    /// 选中的文本还原成源文件的样子。选区可能只切到符号的一半：单独一个制表符记号也算一个制表符。
    pub fn restore(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == self.space {
                out.push(' ');
            } else if c == self.tab {
                out.push('\t');
                chars.next_if_eq(&'\t');
            } else if c != self.cr {
                out.push(c);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jkk_core::engine::diff::DiffLine;

    fn hunks(lines: &[&str]) -> Vec<DiffHunk> {
        vec![DiffHunk {
            old_start: 1,
            new_start: 1,
            header: String::new(),
            lines: lines
                .iter()
                .map(|l| DiffLine {
                    origin: ' ',
                    content: l.to_string(),
                    old_lineno: None,
                    new_lineno: None,
                })
                .collect(),
        }]
    }

    #[test]
    fn marks_spaces_tabs_and_the_trailing_cr() {
        let m = Marks::for_hunks(&[]);
        assert_eq!(m.apply("\ta b \r"), "→\ta∙b∙␍\r");
        assert_eq!(m.apply(""), "");
        assert_eq!(m.apply("\r"), "␍\r");
        // 制表符只有一列宽：只写符号，后面的列才不动
        assert_eq!(m.apply("abc\tx\ty"), "abc→x→\ty");
        assert_eq!(m.restore("abc→x→\ty"), "abc\tx\ty");
        // 行中间的 \r 不是换行符，不标
        assert_eq!(m.apply("a\rb"), "a\rb");
    }

    #[test]
    fn restoring_gives_back_the_source_even_when_it_contains_the_symbols() {
        let lines = ["\tx  y\r", "a → b ∙ c", "␍ 中文\t\t", "·»¶", ""];
        let m = Marks::for_hunks(&hunks(&lines));
        assert_eq!(
            m,
            Marks {
                space: '•',
                tab: '›',
                cr: '◄'
            }
        );
        for line in lines {
            assert_eq!(m.restore(&m.apply(line)), line);
        }
    }

    #[test]
    fn a_selection_that_cuts_a_tab_in_half_still_gives_one_tab() {
        let m = Marks::for_hunks(&[]);
        assert_eq!(m.restore("a→"), "a\t");
        assert_eq!(m.restore("\tb"), "\tb");
        assert_eq!(m.restore("→\t→\t"), "\t\t");
    }
}
