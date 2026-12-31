//! 后台自动 Fetch 的结果怎么说。移植自 `src/engine/autoFetch.ts` 的 `tabTooltip`
//! （测试对应 `tests/vitest/autoFetch.test.ts`）。

use jiff::tz::TimeZone;
use jiff::Timestamp;
use jkk_core::engine::auto_fetch::{AutoFetchStatus, Outcome};

/// 错误原因最多显示这么多字。
const ERROR_MAX: usize = 160;

/// 接在仓库路径后面的一句。关着、还没结果时没有。
///
/// 失败时不提上次成功的时刻：放在一起会让人以为是新的。
pub fn auto_fetch_note(status: &AutoFetchStatus, tz: &TimeZone) -> Option<String> {
    match status.outcome {
        Outcome::Off => return None,
        Outcome::LocalRefspec => {
            return Some("没有自动 Fetch：这个远程的 fetch 配置会直接改本地分支或 tag".to_string())
        }
        _ => {}
    }
    if let Some(error) = &status.last_error {
        return Some(format!("自动 Fetch 失败：{}", first_line(error)));
    }
    let ms = i64::try_from(status.last_success?).ok()?;
    let at = Timestamp::from_millisecond(ms)
        .ok()?
        .to_zoned_datetime(tz.clone());
    Some(format!("上次自动 Fetch：{}", at.strftime("%H:%M")))
}

/// 标签页的悬停说明：仓库路径，当前分支（名字、落后几个），上次自动 Fetch。
pub fn tab_tooltip(
    path: &str,
    branch: Option<(&str, usize)>,
    fetched: Option<&AutoFetchStatus>,
    tz: &TimeZone,
) -> String {
    let mut lines = vec![path.to_string()];
    if let Some((name, behind)) = branch.filter(|(_, behind)| *behind > 0) {
        lines.push(format!("{name} 落后上游 {behind} 个提交"));
    }
    lines.extend(fetched.and_then(|s| auto_fetch_note(s, tz)));
    lines.join("\n")
}

fn first_line(message: &str) -> String {
    let line = message
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.chars().count() > ERROR_MAX {
        let cut: String = line.chars().take(ERROR_MAX).collect();
        format!("{cut}…")
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(outcome: Outcome, success: Option<u64>, error: Option<&str>) -> Option<String> {
        let status = AutoFetchStatus {
            outcome,
            last_success: success,
            last_error: error.map(str::to_string),
        };
        auto_fetch_note(&status, &TimeZone::UTC)
    }

    /// 1970-01-01 09:05 UTC
    const AT: u64 = (9 * 60 + 5) * 60_000;

    #[test]
    fn says_when_it_last_worked() {
        let text = note(Outcome::NotDue, Some(AT), None);
        assert_eq!(text.as_deref(), Some("上次自动 Fetch：09:05"));
        assert_eq!(note(Outcome::NotDue, None, None), None);
    }

    #[test]
    fn a_failure_hides_the_old_success_and_is_kept_short() {
        let long = format!("\n\n  失败{}  \nsecond", "长".repeat(300));
        let text = note(Outcome::Failed, Some(AT), Some(&long)).unwrap_or_default();
        assert!(text.starts_with("自动 Fetch 失败：失败长"), "{text}");
        assert!(text.ends_with('…'));
        assert!(!text.contains("second") && !text.contains("09:05"));
        assert!(text.chars().count() < 200);
    }

    #[test]
    fn a_tab_says_how_far_behind_it_is_and_when_that_was_checked() {
        let status = AutoFetchStatus {
            outcome: Outcome::Fetched,
            last_success: Some(AT),
            last_error: None,
        };
        let tip = |branch, status| tab_tooltip("/w/a", branch, status, &TimeZone::UTC);
        assert_eq!(tip(None, None), "/w/a");
        assert_eq!(tip(Some(("main", 0)), None), "/w/a");
        assert_eq!(
            tip(Some(("main", 2)), Some(&status)),
            "/w/a\nmain 落后上游 2 个提交\n上次自动 Fetch：09:05"
        );
    }

    #[test]
    fn off_says_nothing_and_a_mirror_says_why() {
        assert_eq!(note(Outcome::Off, Some(AT), None), None);
        let text = note(Outcome::LocalRefspec, None, None).unwrap_or_default();
        assert!(text.contains("会直接改本地分支"), "{text}");
    }
}
