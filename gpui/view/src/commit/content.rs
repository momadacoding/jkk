//! 「文件树」页右边：一个文件的内容怎么显示。对应 `FileContentView.tsx`。

#[derive(Debug, PartialEq, Eq)]
pub enum Content {
    /// 没有内容可显示，这是原因
    Note(String),
    Text {
        text: String,
        /// 大小和行数
        meta: String,
    },
}

/// `size` 是完整的字节数；`truncated` 时 `text` 只有开头一段。
pub fn describe(text: Option<String>, size: u64, truncated: bool) -> Content {
    let size_text = format_size(size);
    let Some(text) = text else {
        return Content::Note(format!("二进制文件（{size_text}），无法按行显示"));
    };
    if text.is_empty() {
        return Content::Note("空文件".to_string());
    }
    let lines = text.lines().count();
    let meta = if truncated {
        format!("{size_text}，太大，只显示了前 {lines} 行")
    } else {
        format!("{size_text}，{lines} 行")
    };
    Content::Text { text, meta }
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.;
    let n = bytes as f64;
    if n < KB {
        format!("{bytes} B")
    } else if n < KB * KB {
        format!("{:.1} KB", n / KB)
    } else {
        format!("{:.1} MB", n / KB / KB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(text: &str, size: u64, truncated: bool) -> String {
        match describe(Some(text.to_string()), size, truncated) {
            Content::Text { meta, .. } => meta,
            Content::Note(n) => n,
        }
    }

    #[test]
    fn a_trailing_newline_is_not_one_more_line() {
        assert_eq!(meta("a\nb\n", 4, false), "4 B，2 行");
        assert_eq!(meta("a\r\nb", 4, false), "4 B，2 行");
        assert_eq!(meta("\n", 1, false), "1 B，1 行");
    }

    #[test]
    fn what_cannot_be_shown_says_why() {
        assert_eq!(meta("", 0, false), "空文件");
        let binary = describe(None, 1536, false);
        assert_eq!(
            binary,
            Content::Note("二进制文件（1.5 KB），无法按行显示".into())
        );
        assert_eq!(
            meta("a\n", 3 * 1024 * 1024, true),
            "3.0 MB，太大，只显示了前 1 行"
        );
    }
}
