//! 初始化向导：输入怎么解析，查出来的、做完的怎么说。移植自 `src/engine/svnInit.ts`。

use jkk_core::engine::svn_externals::PinnedExternal;
use jkk_core::engine::svn_gitignore::{GitignoreConflict, GitignoreRule, RuleEffect};
use jkk_core::engine::svn_init::{GitignoreOutcome, InitReport, PhaseTiming};
use jkk_core::error::GitError;

use crate::shell::palette::basename;

use super::health::{describe_health, Note, Tone};

/// 一行一个目录。
pub fn parse_dirs(raw: &str) -> Vec<String> {
    let lines = raw.lines().map(str::trim).filter(|l| !l.is_empty());
    lines.map(str::to_string).collect()
}

/// 引擎靠末尾的 `/` 分目录和单个文件。是目录却没写的，替他补上。
pub fn mark_dirs(entries: Vec<String>, is_dir: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for e in entries {
        let mut e = e.replace('\\', "/");
        if !e.ends_with('/') && is_dir(&e) {
            e.push('/');
        }
        if !out.contains(&e) {
            out.push(e);
        }
    }
    out
}

/// 全角换成半角；中文句号当 `.`；粘贴带进来的零宽字符去掉。
fn narrow(c: char) -> Option<char> {
    match c {
        '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}' => None,
        '\u{3002}' | '\u{FF61}' => Some('.'),
        '\u{3001}' | '\u{FF64}' => Some(','),
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(c) - 0xFEE0),
        c => Some(c),
    }
}

/// 收哪些扩展名。能猜到本意的都改对：切错一个，整条规则就匹配不到任何文件，还没有报错。
pub fn parse_extensions(raw: &str) -> Vec<String> {
    let text: String = raw.chars().filter_map(narrow).collect();
    // 连着的点是两个扩展名挨在一起：`.cs..lua`
    let text = text.replace("..", " .");
    let mut out: Vec<String> = Vec::new();
    for piece in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let piece = match piece.strip_prefix('*') {
            Some(rest) if rest.starts_with('.') => rest,
            _ => piece,
        };
        let piece = piece.trim_end_matches('.');
        if piece.is_empty() {
            continue;
        }
        let ext = if piece == "*" {
            piece.to_string()
        } else {
            format!(".{}", piece.trim_start_matches('.'))
        };
        if !out.contains(&ext) {
            out.push(ext);
        }
    }
    out
}

fn samples(r: &GitignoreRule) -> String {
    if r.samples.is_empty() {
        String::new()
    } else {
        format!("，例如 {}", r.samples.join("、"))
    }
}

/// 建库之前摆出来的：哪些 `.gitignore` 会影响收哪些文件。
pub fn conflicts_note(conflicts: &[GitignoreConflict]) -> Option<Note> {
    if conflicts.is_empty() {
        return None;
    }
    let rule = |r: &GitignoreRule| {
        let what = match r.effect {
            RuleEffect::Includes => format!("多收 {} 个你没选的文件", r.count),
            RuleEffect::Excludes => format!("挡掉 {} 个 SVN 里有的文件", r.count),
        };
        format!("    第 {} 行 `{}`：{what}{}", r.line, r.pattern, samples(r))
    };
    let one = |c: &GitignoreConflict| {
        let mut head = c.full_path.clone();
        if c.versioned {
            head.push_str("（受 SVN 版本控制）");
        }
        if c.active_after_rename {
            head.push_str("（外层的 .gitignore 停用之后才会起作用）");
        }
        let lines = std::iter::once(head).chain(c.rules.iter().map(rule));
        lines.collect::<Vec<_>>().join("\n")
    };
    Some(Note {
        tone: Tone::Warn,
        title: "这些 .gitignore 会影响交给 git 管的文件".into(),
        detail: conflicts.iter().map(one).collect::<Vec<_>>().join("\n\n"),
    })
}

/// 照现在的勾选能不能建，不能时说原因。引擎还会再拦一次。
pub fn blocked(conflicts: &[GitignoreConflict], respect: bool) -> Option<String> {
    if !respect {
        let team: Vec<&str> = conflicts
            .iter()
            .filter(|c| c.versioned)
            .map(|c| c.full_path.as_str())
            .collect();
        return (!team.is_empty()).then(|| {
            format!(
                "{} 受 SVN 版本控制，是团队提交的规则，jkk 不会改它。勾上「尊重已有的 .gitignore 规则」，或先和团队确认",
                team.join("、")
            )
        });
    }
    // 尊重时外层不停用，藏在它后面的不起作用
    let active = conflicts.iter().filter(|c| !c.active_after_rename);
    active
        .filter_map(|c| {
            let r = c.rules.iter().find(|r| r.effect == RuleEffect::Includes)?;
            Some(format!(
                "{} 第 {} 行 `{}` 会把你没选的文件拉进 git。「尊重」只允许少收，不允许多收。取消勾选，或先改掉这一行",
                c.full_path, r.line, r.pattern
            ))
        })
        .next()
}

/// 建好之后要说的，从要紧的到不要紧的。
pub fn done_notes(r: &InitReport) -> Vec<Note> {
    let mut notes = vec![describe_health(&r.health)];
    notes.extend(gitignore_outcome(&r.gitignore));
    notes.extend(pinned(&r.pinned));
    notes.extend(timings(&r.timings));
    notes
}

fn gitignore_outcome(o: &GitignoreOutcome) -> Option<Note> {
    if !o.disabled.is_empty() {
        let mut lines: Vec<String> = o
            .disabled
            .iter()
            .map(|d| format!("{} → {}", d.from, basename(&d.to)))
            .collect();
        lines.push("想恢复就把它改回原名。".into());
        return Some(Note {
            tone: Tone::Warn,
            title: format!("停用了 {} 个 .gitignore", o.disabled.len()),
            detail: lines.join("\n"),
        });
    }
    if !o.respected || o.conflicts.is_empty() {
        return None;
    }
    let mut lines = Vec::new();
    for c in &o.conflicts {
        lines.push(c.full_path.clone());
        for r in c.rules.iter().filter(|r| r.effect == RuleEffect::Excludes) {
            let eg = samples(r);
            lines.push(format!(
                "    第 {} 行 `{}`：{} 个{eg}",
                r.line, r.pattern, r.count
            ));
        }
    }
    Some(Note {
        tone: Tone::Good,
        title: "按 .gitignore 的规则，这些文件没有交给 git 管".into(),
        detail: lines.join("\n"),
    })
}

fn pinned(pinned: &[PinnedExternal]) -> Option<Note> {
    if pinned.is_empty() {
        return None;
    }
    Some(Note {
        tone: Tone::Warn,
        title: format!("选中的目录里有 {} 个钉死版本的 external", pinned.len()),
        detail: pinned_risk(pinned),
    })
}

/// 哪些目录、钉在哪、有什么要当心的。
pub(super) fn pinned_risk(pinned: &[PinnedExternal]) -> String {
    let mut lines: Vec<String> = pinned
        .iter()
        .map(|p| format!("{} → r{}", p.local_path, p.pinned_rev))
        .collect();
    lines.push(String::new());
    lines.push("jkk 还不能更新这种仓库，请用 TortoiseSVN 更新，jkk 会接着跟进。在根目录更新时，SVN 会把上面这些目录退回钉住的 revision；要它们的新内容，再对那个目录单独更新一次。".into());
    lines.join("\n")
}

fn timings(timings: &[PhaseTiming]) -> Option<Note> {
    if timings.is_empty() {
        return None;
    }
    let total = timings.iter().map(|t| t.millis).sum();
    // 一闪而过的不列：看耗时是想知道慢在哪
    let slow = timings.iter().filter(|t| t.millis >= 1000);
    let lines = slow.map(|t| format!("{}  {}", t.phase, duration(t.millis)));
    Some(Note {
        tone: Tone::Good,
        title: format!("用时 {}", duration(total)),
        detail: lines.collect::<Vec<_>>().join("\n"),
    })
}

/// 和引擎附在错误末尾的耗时同一种写法。
fn duration(millis: u64) -> String {
    let tenths = (millis + 50) / 100;
    if tenths < 600 {
        return format!("{}.{} 秒", tenths / 10, tenths % 10);
    }
    let secs = (millis + 500) / 1000;
    format!("{} 分 {} 秒", secs / 60, secs % 60)
}

/// 清单里出现了没给用户看过的 `.gitignore`：重新查一遍，摆出来再让他点。
pub fn needs_another_look(e: &GitError) -> bool {
    e.code == "svn_gitignore_unconfirmed"
}

/// 没做成：第一行作标题，其余原样留着，下面接着说怎么办。
pub fn failed(e: &GitError) -> Note {
    // 原文里的 ** 是给别处加粗用的
    let message = e.message.replace("**", "");
    let (title, rest) = message.split_once('\n').unwrap_or((&message, ""));
    let parts = [rest.trim_matches('\n'), hint(e)];
    let parts: Vec<&str> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    Note {
        tone: Tone::Bad,
        title: title.to_string(),
        detail: parts.join("\n\n"),
    }
}

/// 引擎的说明里没讲怎么办的，在这里补上。别的它自己都讲了。
fn hint(e: &GitError) -> &'static str {
    match e.code.as_str() {
        "svn_cross_repo" => "把范围收到同一个 SVN 仓库内再试。",
        "svn_baseline_lying" => "刚建的 .git 已经删掉。列出的不是你的本地修改，而是磁盘与服务器对不上、svn 又说没改过的文件，多半是漏了一次完整的更新。用 TortoiseSVN 在根目录更新一次再试。",
        "svn_baseline_index_conflict" => "同一个路径在服务器和本地，一边是文件，一边是目录。在 TortoiseSVN 里更新或还原它，两边一致之后再试。",
        "include_set_mismatch" => "被某个 .gitignore 挡掉的：那个 .gitignore 不在 SVN 里，就挪走它或删掉对应的行；在 SVN 里就别改，改了会成为一处要提交的改动。在别的 git 仓库里的：把那个目录移出范围。",
        _ => "",
    }
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
