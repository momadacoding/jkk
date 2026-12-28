//! 一个文件交给哪个外部工具对比或合并，以及工具退出后要不要说一声。移植自 `src/engine/externalTools.ts`。

use jkk_core::engine::external_launch::ExternalToolExited;
use jkk_core::engine::external_tools_config::{ExternalTool, ExternalToolsConfig};

/// 文件名是否匹配：只支持 `*` 和 `?`，不区分大小写。其余字符（`[`、`+`、`.`）按字面算。
fn matches_pattern(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let s: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut si) = (0, 0);
    // 最近一个 `*` 的位置，以及它当时对齐到哪里，失配时从这里回溯
    let mut star: Option<(usize, usize)> = None;
    while let Some(c) = s.get(si) {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, si));
                pi += 1;
            }
            Some(x) if *x == '?' || x == c => {
                pi += 1;
                si += 1;
            }
            _ => {
                let Some((at, from)) = star else { return false };
                star = Some((at, from + 1));
                pi = at + 1;
                si = from + 1;
            }
        }
    }
    p.get(pi..)
        .is_some_and(|rest| rest.iter().all(|c| *c == '*'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Diff,
    Merge,
}

impl Job {
    /// 这个工具配了做这件事的参数。
    fn can(self, tool: &ExternalTool) -> bool {
        match self {
            Job::Diff => tool.diff_args.is_some(),
            Job::Merge => tool.merge_args.is_some(),
        }
    }
}

/// 这个文件该用哪个工具：第一条命中的规则说了算，规则没写这件事就用默认的。
///
/// 选中的工具做不了、或配置里找不到时返回 None，不换别的：规则存在的意义
/// 就是不让场景文件落到文本工具手里。
fn chosen<'a>(cfg: &'a ExternalToolsConfig, path: &str, job: Job) -> Option<&'a ExternalTool> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let rule = cfg
        .rules
        .iter()
        .find(|r| r.patterns.iter().any(|p| matches_pattern(p, name)));
    let id = match job {
        Job::Diff => rule
            .and_then(|r| r.diff.as_ref())
            .or(cfg.default_diff.as_ref()),
        Job::Merge => rule
            .and_then(|r| r.merge.as_ref())
            .or(cfg.default_merge.as_ref()),
    }?;
    cfg.tools
        .iter()
        .find(|t| t.id == *id)
        .filter(|t| job.can(t))
}

/// 能处理这个文件的工具：按规则选中的那个，和其余做得了的。
pub fn tools_for<'a>(
    cfg: &'a ExternalToolsConfig,
    path: &str,
    job: Job,
) -> (Option<&'a ExternalTool>, Vec<&'a ExternalTool>) {
    let first = chosen(cfg, path, job);
    let others = cfg
        .tools
        .iter()
        .filter(|t| job.can(t) && first.is_none_or(|f| f.id != t.id))
        .collect();
    (first, others)
}

/// 工具没有正常结束时说一句。退出码从不用来判断冲突解决了没有。
pub fn exit_problem(exit: &ExternalToolExited) -> Option<String> {
    let tool = &exit.tool_label;
    if let Some(e) = &exit.error {
        return Some(format!("{tool}：{e}"));
    }
    if exit.success {
        return None;
    }
    Some(match (exit.code, &exit.code_message) {
        (None, _) => format!("{tool} 被异常终止"),
        (Some(code), Some(why)) => format!("{tool} 退出码 {code}：{why}"),
        (Some(code), None) => format!("{tool} 退出码 {code}，可能没有正常完成"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jkk_core::engine::external_tools_config::ToolRule;

    fn tool(id: &str, merges: bool) -> ExternalTool {
        ExternalTool {
            id: id.into(),
            label: id.to_uppercase(),
            program: id.into(),
            diff_args: None,
            merge_args: merges.then(Vec::new),
            success_exit_codes: None,
            exit_code_messages: None,
        }
    }

    fn config() -> ExternalToolsConfig {
        let rule = |pattern: &str, merge: Option<&str>| ToolRule {
            patterns: vec![pattern.into()],
            diff: None,
            merge: merge.map(Into::into),
        };
        ExternalToolsConfig {
            version: 1,
            default_diff: None,
            default_merge: Some("bc".into()),
            rules: vec![
                rule("*.unity", Some("yaml")),
                rule("*.unity", Some("bc")),
                rule("*.lua", None),
                rule("*.dat", Some("viewer")),
                rule("*.gone", Some("missing")),
            ],
            tools: vec![tool("bc", true), tool("yaml", true), tool("viewer", false)],
        }
    }

    #[test]
    fn patterns_match_whole_names_without_regard_to_case() {
        for (pattern, name, want) in [
            ("*.unity", "Main.UNITY", true),
            ("*.unity", "Main.unity.meta", false),
            ("a?.txt", "a中.txt", true),
            ("a?.txt", "a.txt", false),
            ("a[1]+.txt", "a[1]+.txt", true),
            ("a[1].txt", "a1.txt", false),
            ("*a*b*c", "xxaxbxbxc", true),
            ("*a*b*c", "xxaxcxb", false),
            ("*", "", true),
            ("", "a", false),
        ] {
            assert_eq!(matches_pattern(pattern, name), want, "{pattern} {name}");
        }
    }

    #[test]
    fn the_first_matching_rule_picks_the_tool() {
        let cfg = config();
        let id = |path| chosen(&cfg, path, Job::Merge).map(|t| t.id.as_str());
        assert_eq!(id("Assets/Main.unity"), Some("yaml"));
        assert_eq!(id("Assets\\Main.unity"), Some("yaml"));
        assert_eq!(id("dir.unity/a.txt"), Some("bc"));
        assert_eq!(id("Alpha.lua"), Some("bc"));
        // 选中的做不了合并、或没有这个工具：不悄悄换
        assert_eq!(id("a.dat"), None);
        assert_eq!(id("a.gone"), None);
        let none = ExternalToolsConfig {
            default_merge: None,
            ..config()
        };
        assert!(chosen(&none, "a.txt", Job::Merge).is_none());
    }

    #[test]
    fn the_other_tools_are_still_offered() {
        let cfg = config();
        let ids = |path| {
            let (first, others) = tools_for(&cfg, path, Job::Merge);
            let others: Vec<&str> = others.iter().map(|t| t.id.as_str()).collect();
            (first.map(|t| t.id.as_str()), others)
        };
        assert_eq!(ids("a.unity"), (Some("yaml"), vec!["bc"]));
        assert_eq!(ids("a.dat"), (None, vec!["bc", "yaml"]));
    }

    #[test]
    fn comparing_has_its_own_rules_and_default() {
        let mut cfg = config();
        cfg.default_diff = Some("bc".into());
        cfg.rules[0].diff = Some("viewer".into());
        for tool in &mut cfg.tools {
            tool.diff_args = (tool.id != "yaml").then(Vec::new);
        }
        let ids = |path| {
            let (first, others) = tools_for(&cfg, path, Job::Diff);
            let others: Vec<&str> = others.iter().map(|t| t.id.as_str()).collect();
            (first.map(|t| t.id.as_str()), others)
        };
        assert_eq!(ids("a.txt"), (Some("bc"), vec!["viewer"]));
        // 同一条规则，对比和合并用的不是同一个工具
        assert_eq!(ids("a.unity"), (Some("viewer"), vec!["bc"]));
    }

    #[test]
    fn only_a_tool_that_failed_is_mentioned() {
        let exit = |code, success, why: Option<&str>, error: Option<&str>| {
            exit_problem(&ExternalToolExited {
                worktree: String::new(),
                file: "a.txt".into(),
                tool_label: "BC".into(),
                code,
                error: error.map(Into::into),
                success,
                code_message: why.map(Into::into),
            })
        };
        // Beyond Compare 用 13 表示「有差异」
        assert_eq!(exit(Some(13), true, None, None), None);
        assert_eq!(
            exit(Some(103), false, Some("找不到程序"), None).as_deref(),
            Some("BC 退出码 103：找不到程序")
        );
        assert_eq!(
            exit(Some(1), false, None, None).as_deref(),
            Some("BC 退出码 1，可能没有正常完成")
        );
        assert_eq!(
            exit(None, false, None, None).as_deref(),
            Some("BC 被异常终止")
        );
        assert_eq!(
            exit(None, false, None, Some("等不到")).as_deref(),
            Some("BC：等不到")
        );
    }
}
