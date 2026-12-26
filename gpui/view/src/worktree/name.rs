//! 新建 worktree 时起的名字。移植自 `src/engine/worktreeName.ts`，测试对应
//! `tests/vitest/worktreeName.test.ts`。
//!
//! 名字既是 `.worktrees/` 下的一级目录名，也是新分支名，两边的规矩都要守。

/// 不合法时返回原因。`taken` 是已有 worktree 的目录名，`branches` 是本地分支的短名。
pub fn problem(raw: &str, taken: &[String], branches: &[String]) -> Option<String> {
    let name = raw.trim();
    let lower = name.to_lowercase();
    let same = |other: &String| other.to_lowercase() == lower;
    let forbidden = |c: char| {
        // JS 的 \s 还包含 BOM
        c.is_whitespace() || c.is_ascii_control() || c == '\u{feff}' || "<>:\"|?*~^[]".contains(c)
    };
    let text = if name.is_empty() {
        "名字不能为空。"
    } else if name.contains(['/', '\\']) {
        "名字里不能有 / 或 \\，它只是 .worktrees 下的一级目录。"
    } else if name.starts_with(['.', '-']) {
        "名字不能以 . 或 - 开头。"
    } else if name.contains(forbidden) {
        "名字里不能有空格或 < > : \" | ? * ~ ^ [ ] 这些字符。"
    } else if name.contains("..") || name.contains("@{") {
        "名字里不能有 .. 或 @{。"
    } else if name.ends_with('.') || lower.ends_with(".lock") {
        "名字不能以 . 或 .lock 结尾。"
    } else if name.chars().count() > 100 {
        "名字太长了，100 个字符以内。"
    } else if name == "@" || lower == "head" {
        return Some(format!("{name} 不能当分支名，换一个。"));
    } else if is_device_name(&lower) {
        return Some(format!("{name} 是 Windows 保留的名字，换一个。"));
    } else if taken.iter().any(same) {
        return Some(format!("已经有一个叫 {name} 的 worktree 了。"));
    } else if branches.iter().any(same) {
        return Some(format!("已经有一条叫 {name} 的分支了，换一个名字。"));
    } else {
        return None;
    };
    Some(text.to_string())
}

/// Windows 的设备名，带不带扩展名都不能当目录名。
fn is_device_name(lower: &str) -> bool {
    let stem = lower.split('.').next().unwrap_or(lower);
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit()))
    };
    ["con", "prn", "aux", "nul"].contains(&stem) || numbered("com") || numbered("lpt")
}

/// 预填的名字，直接回车也能建。
pub fn default_name(now_ms: u128) -> String {
    format!("wt-{now_ms}")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
mod tests {
    use super::*;

    fn check(name: &str) -> Option<String> {
        problem(name, &[], &[])
    }

    #[test]
    fn ordinary_names_pass() {
        for name in [
            "wt-1766400000000",
            "feature-x",
            "fix_登录超时",
            "v1.2",
            "  wt  ",
            "console",
            "header",
            "com10",
            &default_name(1_766_400_000_000),
        ] {
            assert_eq!(check(name), None, "{name}");
        }
    }

    #[test]
    fn bad_names_say_why() {
        for (name, hint) in [
            ("", "为空"),
            ("   ", "为空"),
            ("a/b", "/"),
            ("a\\b", "/"),
            ("..", "开头"),
            (".hidden", "开头"),
            ("-x", "开头"),
            ("a b", "空格"),
            ("a:b", "空格"),
            ("a*b", "空格"),
            ("a~1", "空格"),
            ("a\u{7f}b", "空格"),
            ("a..b", ".."),
            ("a@{1}", "@{"),
            ("x.", "结尾"),
            ("x.lock", "结尾"),
            ("x.LOCK", "结尾"),
            ("con", "保留"),
            ("NUL", "保留"),
            ("com1", "保留"),
            ("lpt9", "保留"),
            ("aux.txt", "保留"),
            ("@", "分支名"),
            ("head", "分支名"),
        ] {
            let why = check(name).unwrap();
            assert!(why.contains(hint), "{name}: {why}");
        }
    }

    #[test]
    fn length_counts_characters_not_bytes() {
        assert_eq!(check(&"长".repeat(100)), None);
        assert!(check(&"a".repeat(101)).unwrap().contains("太长"));
    }

    #[test]
    fn names_already_in_use_are_refused_whatever_the_case() {
        let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let (used, none) = (list(&["feature"]), list(&[]));
        assert!(problem("Feature", &used, &none)
            .unwrap()
            .contains("worktree"));
        assert!(problem("Feature", &none, &used).unwrap().contains("分支"));
        assert_eq!(problem("feature-2", &used, &used), None);
    }
}
