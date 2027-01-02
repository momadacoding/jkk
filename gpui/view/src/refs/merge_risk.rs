//! 会触发合并的命令之前：`.gitattributes` 要用的 merge driver 没配，git 会把冲突标记
//! 写进场景文件。平时挂一条横幅，合并前再问。移植自 `src/engine/mergeDrivers.ts`。

use jkk_core::engine::merge_drivers::{DriverReport, DriverState};

use crate::changes::confirm::Confirm;

/// 图上面那条横幅里的一条。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverNote {
    /// 收起时看到的一句
    pub title: String,
    pub detail: String,
    /// 可以复制的配置示例。只有「完全没配」才有
    pub example: Option<String>,
    /// 合并会写坏文件，或者直接失败
    pub severe: bool,
}

/// 名字换成实际缺的那个。
fn example(name: &str) -> String {
    [
        "# 全局 ~/.gitconfig（每台机器各配一次），以 UnityYAMLMerge 为例：",
        &format!("[merge \"{name}\"]"),
        "    name = Unity SmartMerge",
        "    driver = '<UnityYAMLMerge.exe 的完整路径>' merge -h -p --force --fallback none %O %B %A %A",
    ]
    .join("\n")
}

/// 仓库顶部的横幅。命令行或别的客户端里发起的合并拦不住，只能靠它提醒。
/// 严重的在前；没查完的也要说，不能显示成配置正常。
pub fn driver_notes(report: &DriverReport) -> Vec<DriverNote> {
    let mut notes = Vec::new();
    for f in &report.findings {
        let name = &f.name;
        let (title, detail, severe) = match &f.state {
            DriverState::Ok => continue,
            DriverState::Missing => {
                let who = f.sample_paths.first();
                let who = who.map_or("一些文件".to_string(), |p| format!("{p} 等文件"));
                (
                    format!("本机没有配置 merge driver {name}，合并可能写坏文件"),
                    format!(
                        ".gitattributes 让 {who}用它合并，但本机 git 配置里没有定义。\
                         在这台机器上合并时，git 会往这些文件里写冲突标记，Unity 场景会被写坏。"
                    ),
                    true,
                )
            }
            DriverState::Incomplete => (
                format!("merge driver {name} 只配了一部分，合并会直接失败"),
                "缺少 driver 命令。在这台机器上，所有涉及这类文件的合并都会失败。".to_string(),
                true,
            ),
            DriverState::ProgramMissing { program } => (
                format!("merge driver {name} 的程序不存在，冲突要手动解决"),
                format!("它指向 {program}。合并时它会失败，不会自动合并。"),
                false,
            ),
        };
        notes.push(DriverNote {
            title,
            detail,
            example: matches!(f.state, DriverState::Missing).then(|| example(name)),
            severe,
        });
    }
    if let Some(why) = &report.incomplete {
        notes.push(DriverNote {
            title: "merge driver 没有检查完".to_string(),
            detail: why.clone(),
            example: None,
            severe: false,
        });
    }
    notes.sort_by_key(|n| !n.severe);
    notes
}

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
             建议先按顶部横幅的示例配好 driver 再合并。"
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

    #[test]
    fn every_problem_gets_a_note_and_the_severe_ones_come_first() {
        let mut fine = report(vec![DriverState::Ok]);
        fine.incomplete = None;
        assert_eq!(driver_notes(&fine), []);

        let program = "C:/gone.exe".to_string();
        let mut found = report(vec![
            DriverState::ProgramMissing { program },
            DriverState::Missing,
            DriverState::Incomplete,
        ]);
        found.findings[1].sample_paths = vec!["a.unity".into(), "b.unity".into()];
        let notes = driver_notes(&found);
        let severe: Vec<_> = notes.iter().map(|n| n.severe).collect();
        assert_eq!(severe, [true, true, false, false]);
        assert!(notes[0].detail.contains("a.unity 等文件"));
        let example = notes[0].example.as_deref();
        assert!(example.is_some_and(|e| e.contains("[merge \"d1\"]")));
        assert!(notes[1..].iter().all(|n| n.example.is_none()));
        assert!(notes[2].detail.contains("C:/gone.exe"));
        assert_eq!(notes[3].detail, "没查完");
    }
}
