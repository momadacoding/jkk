//! 会触发合并的命令之前：`.gitattributes` 要用的 merge driver 没配，git 会把冲突标记
//! 写进场景文件。移植自 `src/engine/mergeDrivers.ts` 的 `mergeRiskConfirm`。

use jkk_core::engine::merge_drivers::{DriverReport, DriverState};

use crate::changes::confirm::Confirm;

/// 只拦「完全没配」。配了一半时 git 自己会报错、什么都不改。
pub fn merge_risk(report: &DriverReport) -> Option<Confirm> {
    let missing: Vec<&str> = report
        .findings
        .iter()
        .filter(|f| matches!(f.state, DriverState::Missing))
        .map(|f| f.name.as_str())
        .collect();
    if missing.is_empty() {
        return None;
    }
    Some(Confirm {
        title: "合并前确认".to_string(),
        message: format!(
            "本机 git 配置里没有定义 merge driver {}，.gitattributes 却要求用它合并。",
            missing.join("、")
        ),
        warning: Some(
            "git 会退回逐行文本合并，往这些文件里写冲突标记，Unity 场景会被写坏。\
             建议先配好 driver 再合并。"
                .to_string(),
        ),
        ok: "仍然继续",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jkk_core::engine::merge_drivers::DriverFinding;

    fn report(states: Vec<DriverState>) -> DriverReport {
        DriverReport {
            findings: states
                .into_iter()
                .enumerate()
                .map(|(i, state)| DriverFinding {
                    name: format!("d{i}"),
                    state,
                    sample_paths: Vec::new(),
                })
                .collect(),
            incomplete: Some("没查完".into()),
        }
    }

    #[test]
    fn only_a_missing_driver_asks_first() {
        assert_eq!(merge_risk(&report(vec![])), None);
        let fine = vec![DriverState::Ok, DriverState::Incomplete];
        assert_eq!(merge_risk(&report(fine)), None);
        let asked = merge_risk(&report(vec![
            DriverState::Missing,
            DriverState::Ok,
            DriverState::Missing,
        ]));
        assert!(asked.is_some_and(|c| c.message.contains("d0、d2")));
    }
}
