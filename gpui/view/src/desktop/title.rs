//! 窗口标题里的版本。同时开着几份构建时，只有标题能分清是哪一份。

/// 只有正好在 `v<version>` 这个 tag 上的 release 才显示裸版本号，免得开发构建冒充正式版。
/// 开发构建再带上 checkout 的目录名：几个 worktree 停在同一个提交上时靠它分开。
pub fn version_title(
    version: &str,
    describe: Option<&str>,
    dev: bool,
    checkout: Option<&str>,
) -> String {
    let mut title = format!("jkk {version}");
    match describe.filter(|d| !d.is_empty()) {
        Some(d) if d == format!("v{version}") => {}
        Some(d) => title.push_str(&format!(" ({d})")),
        None => title.push_str(" (未知提交)"),
    }
    match checkout {
        Some(name) if dev => title.push_str(&format!(" [dev · {name}]")),
        _ if dev => title.push_str(" [dev]"),
        _ => {}
    }
    title
}

/// `<checkout>/gpui/app` 里 `<checkout>` 的目录名。按字符串切：编译期的路径可能用另一种分隔符。
pub fn checkout_name(manifest_dir: &str) -> Option<&str> {
    manifest_dir
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .rev()
        .nth(2)
}

#[cfg(test)]
mod tests {
    use super::{checkout_name, version_title};

    #[test]
    fn only_a_release_on_its_own_tag_shows_a_bare_version() {
        let release = |describe| version_title("0.6.0", describe, false, Some("jkk"));
        assert_eq!(release(Some("v0.6.0")), "jkk 0.6.0");
        assert_eq!(release(Some("v0.6.0-3-g61")), "jkk 0.6.0 (v0.6.0-3-g61)");
        // 版本号升了、tag 还没打
        assert_eq!(release(Some("v0.5.0")), "jkk 0.6.0 (v0.5.0)");
        assert_eq!(release(None), "jkk 0.6.0 (未知提交)");
        assert_eq!(release(Some("")), "jkk 0.6.0 (未知提交)");
    }

    #[test]
    fn a_dev_build_says_which_checkout_it_is() {
        let dev = |checkout| version_title("0.6.0", Some("v0.6.0"), true, checkout);
        assert_eq!(dev(Some("wt")), "jkk 0.6.0 [dev · wt]");
        assert_eq!(dev(None), "jkk 0.6.0 [dev]");
        assert_eq!(checkout_name("/src/wt/gpui/app"), Some("wt"));
        assert_eq!(checkout_name(r"D:\src\wt\gpui\app\"), Some("wt"));
        assert_eq!(checkout_name("/app"), None);
    }
}
