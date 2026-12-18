//! 把 unified patch 拆成逐行结构，给需要自己画 diff 的原型（iced）用。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    /// `diff --git` / `---` / `+++` / `index` 等文件头
    FileHeader,
    Hunk,
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    /// 不含 +/-/空格 前缀、不含换行
    pub text: String,
}

pub fn parse_patch(patch: &str) -> Vec<DiffLine> {
    let mut out = Vec::new();
    let (mut old_no, mut new_no) = (0u32, 0u32);
    let mut in_hunk = false;
    for raw in patch.lines() {
        if raw.starts_with("diff --git ") {
            in_hunk = false;
        }
        if let Some(rest) = raw.strip_prefix("@@ ") {
            (old_no, new_no) = parse_hunk_header(rest);
            in_hunk = true;
            out.push(DiffLine {
                kind: DiffLineKind::Hunk,
                old_no: None,
                new_no: None,
                text: raw.to_string(),
            });
            continue;
        }
        if !in_hunk {
            out.push(DiffLine {
                kind: DiffLineKind::FileHeader,
                old_no: None,
                new_no: None,
                text: raw.to_string(),
            });
            continue;
        }
        let (kind, text) = match raw.as_bytes().first() {
            Some(b'+') => (DiffLineKind::Added, &raw[1..]),
            Some(b'-') => (DiffLineKind::Removed, &raw[1..]),
            Some(b' ') => (DiffLineKind::Context, &raw[1..]),
            // `\ No newline at end of file` 之类
            _ => (DiffLineKind::FileHeader, raw),
        };
        let (o, n) = match kind {
            DiffLineKind::Added => {
                new_no += 1;
                (None, Some(new_no - 1))
            }
            DiffLineKind::Removed => {
                old_no += 1;
                (Some(old_no - 1), None)
            }
            DiffLineKind::Context => {
                old_no += 1;
                new_no += 1;
                (Some(old_no - 1), Some(new_no - 1))
            }
            _ => (None, None),
        };
        out.push(DiffLine {
            kind,
            old_no: o,
            new_no: n,
            text: text.to_string(),
        });
    }
    out
}

/// `-12,5 +14,7 @@ ...` → (12, 14)
fn parse_hunk_header(rest: &str) -> (u32, u32) {
    let mut parts = rest.split_whitespace();
    let num = |s: Option<&str>| {
        s.and_then(|s| s.get(1..))
            .and_then(|s| s.split(',').next())
            .and_then(|s| s.parse().ok())
            .unwrap_or(1)
    };
    (num(parts.next()), num(parts.next()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_lines_per_side() {
        let patch = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -3,2 +3,2 @@ fn\n ctx\n-old\n+new\n";
        let lines = parse_patch(patch);
        let kinds: Vec<_> = lines.iter().map(|l| l.kind).collect();
        use DiffLineKind::*;
        assert_eq!(
            kinds,
            vec![
                FileHeader, FileHeader, FileHeader, Hunk, Context, Removed, Added
            ]
        );
        assert_eq!((lines[4].old_no, lines[4].new_no), (Some(3), Some(3)));
        assert_eq!((lines[5].old_no, lines[5].new_no), (Some(4), None));
        assert_eq!((lines[6].old_no, lines[6].new_no), (None, Some(4)));
        assert_eq!(lines[6].text, "new");
    }

    #[test]
    fn empty_patch_is_empty() {
        assert!(parse_patch("").is_empty());
    }

    #[test]
    fn plus_plus_plus_header_is_not_an_added_line() {
        let lines = parse_patch("--- a/x\n+++ b/x\n");
        assert!(lines.iter().all(|l| l.kind == DiffLineKind::FileHeader));
    }
}
