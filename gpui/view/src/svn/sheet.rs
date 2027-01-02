//! 弹框和结果行的内容。这里只决定写什么，怎么画在界面那边。

use jkk_core::engine::external_diff::DiffTarget;

use super::conflicts::Resolve;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Text,
    /// 补充说明
    Dim,
    Heading,
    /// 文件名、冲突预览
    Mono,
    Good,
    Bad,
}

/// 一行后面的按钮。
#[derive(Debug, Clone)]
pub enum Pick {
    Compare(DiffTarget),
    Resolve(Resolve),
}

#[derive(Debug, Clone)]
pub struct Line {
    pub style: Style,
    pub text: String,
    pub picks: Vec<Pick>,
}

/// 报告底下要不要问「我的 SVN 用户名」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskUser {
    IfUnknown,
    /// 有拿不准的暂存：认出来的名字可能不是提交时用的那个
    Always,
}

impl AskUser {
    pub const WHY: &str = "用来判断「这次 SVN 提交是不是我的」。是我的，分支和暂存里的旧版本才能让位给 SVN 的版本；不知道时一律当成别人的，不会丢东西，只是要多确认几次。";

    pub fn needed(self, known: Option<&str>) -> bool {
        self == AskUser::Always || known.is_none()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Sheet {
    pub title: String,
    pub lines: Vec<Line>,
    pub ask_user: Option<AskUser>,
}

impl Sheet {
    pub fn new(title: impl Into<String>) -> Self {
        Sheet {
            title: title.into(),
            lines: Vec::new(),
            ask_user: None,
        }
    }

    /// 原文里的换行拆成多行。
    pub fn add(&mut self, style: Style, text: &str) -> &mut Self {
        self.lines.extend(text.lines().map(|l| Line {
            style,
            text: l.to_string(),
            picks: Vec::new(),
        }));
        self
    }

    pub fn text(&mut self, text: &str) -> &mut Self {
        self.add(Style::Text, text)
    }

    pub fn gap(&mut self) -> &mut Self {
        self.lines.push(Line {
            style: Style::Text,
            text: String::new(),
            picks: Vec::new(),
        });
        self
    }

    /// 给刚加的那一行配上按钮。
    pub fn pick(&mut self, picks: Vec<Pick>) -> &mut Self {
        if let Some(line) = self.lines.last_mut() {
            line.picks = picks;
        }
        self
    }

    /// 测试和复制用。
    pub fn plain(&self) -> String {
        let lines: Vec<&str> = self.lines.iter().map(|l| l.text.as_str()).collect();
        lines.join("\n")
    }
}

/// 做完之后留在顶部的一行。
#[derive(Debug, Clone)]
pub struct Said {
    /// 要用户留意，不会被下一次的结果盖掉
    pub attention: bool,
    pub title: String,
    pub summary: String,
    pub sheet: Option<Sheet>,
}

const LISTED: usize = 20;

pub(super) fn listed(items: &[String]) -> String {
    let mut lines: Vec<String> = items
        .iter()
        .take(LISTED)
        .map(|f| format!("· {f}"))
        .collect();
    if items.len() > LISTED {
        lines.push(format!("…还有 {} 个", items.len() - LISTED));
    }
    lines.join("\n")
}

pub(super) fn short(oid: &str) -> &str {
    oid.get(..10).unwrap_or(oid)
}
