//! diff 面板的一排开关。对应 `src/engine/diffPrefs.ts`（测试对应 `tests/vitest/diffPrefs.test.ts`）。

use jkk_core::engine::diff::{DiffViewOptions, FULL_FILE_CONTEXT};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffPrefs {
    /// 左右分栏；关着是上下合在一栏
    pub split: bool,
    /// 只差行尾 `\r` 的一删一增当作没改（`eol.rs`）
    pub ignore_eol: bool,
    /// 忽略所有空白的改动（同 `git diff -w`）
    pub ignore_whitespace: bool,
    /// 空格、制表符、行尾 `\r` 画成可见的符号
    pub show_invisibles: bool,
    /// 长行折到下一行显示
    pub wrap: bool,
    /// 每个 hunk 前后的上下文行数，取 `CONTEXT_STEPS` 里的值
    pub context_lines: u32,
    /// 显示整个文件；开着时 `context_lines` 不起作用
    pub full_file: bool,
}

impl Default for DiffPrefs {
    fn default() -> Self {
        DiffPrefs {
            split: false,
            ignore_eol: true,
            ignore_whitespace: false,
            show_invisibles: false,
            wrap: false,
            context_lines: 3,
            full_file: false,
        }
    }
}

/// 「减少 / 增加上下文」按一下走一档。3 是 git 的默认值。
pub const CONTEXT_STEPS: [u32; 8] = [0, 1, 3, 5, 10, 25, 50, 100];

impl DiffPrefs {
    /// 读存档：坏的、缺的字段一律回到默认，不让一份旧存档把面板弄坏。
    pub fn parse(raw: &str) -> Self {
        let default = Self::default();
        let Ok(data) = serde_json::from_str::<Value>(raw) else {
            return default;
        };
        let flag = |key: &str, or: bool| data.get(key).and_then(Value::as_bool).unwrap_or(or);
        DiffPrefs {
            split: flag("split", default.split),
            ignore_eol: flag("ignoreEol", default.ignore_eol),
            ignore_whitespace: flag("ignoreWhitespace", default.ignore_whitespace),
            show_invisibles: flag("showInvisibles", default.show_invisibles),
            wrap: flag("wrap", default.wrap),
            context_lines: data
                .get("contextLines")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| CONTEXT_STEPS.contains(n))
                .unwrap_or(default.context_lines),
            full_file: flag("fullFile", default.full_file),
        }
    }

    /// 存档的字段名与 Tauri 版 `localStorage` 里的那份相同。
    pub fn to_json(self) -> String {
        json!({
            "split": self.split,
            "ignoreEol": self.ignore_eol,
            "ignoreWhitespace": self.ignore_whitespace,
            "showInvisibles": self.show_invisibles,
            "wrap": self.wrap,
            "contextLines": self.context_lines,
            "fullFile": self.full_file,
        })
        .to_string()
    }

    /// 传给引擎的选项。只有它变了才要重读，其余开关只是换个画法。
    pub fn backend(&self) -> DiffViewOptions {
        DiffViewOptions {
            context_lines: Some(if self.full_file {
                FULL_FILE_CONTEXT
            } else {
                self.context_lines
            }),
            ignore_whitespace: self.ignore_whitespace,
        }
    }

    /// 重切 hunk 用的上下文行数：整个文件时不限。
    pub fn effective_context(&self) -> usize {
        if self.full_file {
            usize::MAX
        } else {
            self.context_lines as usize
        }
    }

    /// 上下文加一档；整个文件开着或已经到头时为 None（按钮禁用）。
    pub fn more_context(&self) -> Option<u32> {
        CONTEXT_STEPS
            .into_iter()
            .find(|&n| n > self.context_lines)
            .filter(|_| !self.full_file)
    }

    /// 上下文减一档，规则同上。
    pub fn less_context(&self) -> Option<u32> {
        CONTEXT_STEPS
            .into_iter()
            .rev()
            .find(|&n| n < self.context_lines)
            .filter(|_| !self.full_file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_context(context_lines: u32) -> DiffPrefs {
        DiffPrefs {
            context_lines,
            ..Default::default()
        }
    }

    #[test]
    fn broken_or_missing_saves_fall_back_to_the_defaults() {
        for raw in ["", "{", "null", "42", "\"x\"", "[]"] {
            assert_eq!(DiffPrefs::parse(raw), DiffPrefs::default(), "{raw}");
        }
    }

    #[test]
    fn each_field_is_checked_on_its_own() {
        let p = DiffPrefs::parse(
            r#"{"split":true,"ignoreEol":"no","contextLines":7,"wrap":true,"extra":1}"#,
        );
        let expected = DiffPrefs {
            split: true,
            wrap: true,
            ..Default::default()
        };
        assert_eq!(p, expected);
        for bad in ["-1", "3.5", "99999999999"] {
            let p = DiffPrefs::parse(&format!("{{\"contextLines\":{bad}}}"));
            assert_eq!(p.context_lines, 3, "{bad}");
        }
    }

    #[test]
    fn a_save_reads_back_the_same() {
        let p = DiffPrefs {
            split: true,
            ignore_eol: false,
            ignore_whitespace: true,
            show_invisibles: true,
            wrap: true,
            context_lines: 25,
            full_file: true,
        };
        assert_eq!(DiffPrefs::parse(&p.to_json()), p);
    }

    #[test]
    fn context_moves_one_step_and_stops_at_the_ends() {
        assert_eq!(with_context(3).more_context(), Some(5));
        assert_eq!(with_context(3).less_context(), Some(1));
        assert_eq!(with_context(0).less_context(), None);
        assert_eq!(with_context(100).more_context(), None);
        let full = DiffPrefs {
            full_file: true,
            ..Default::default()
        };
        assert_eq!((full.more_context(), full.less_context()), (None, None));
    }

    #[test]
    fn only_context_and_whitespace_need_a_reread() {
        let base = DiffPrefs::default();
        let drawn = DiffPrefs {
            split: true,
            wrap: true,
            show_invisibles: true,
            ignore_eol: false,
            ..base
        };
        assert_eq!(drawn.backend(), base.backend());
        assert_ne!(with_context(5).backend(), base.backend());
        let full = DiffPrefs {
            full_file: true,
            ignore_whitespace: true,
            ..base
        };
        assert_eq!(full.backend().context_lines, Some(FULL_FILE_CONTEXT));
        assert!(full.backend().ignore_whitespace);
        assert_eq!(full.effective_context(), usize::MAX);
        assert_eq!(base.effective_context(), 3);
    }
}
