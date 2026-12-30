//! 「有事要你看」：SVN 自动跟进被挡下时，任务栏闪一下并加角标，托盘图标加点、提示里写原因。
//! 原因只写在窗口里的横幅上时，人不在看这个窗口就一直不知道。

use std::collections::BTreeMap;

use jkk_core::engine::path::normalize;

use crate::shell::palette::basename;

/// 提醒用的橙色，不透明。和横幅上「请确认」那一档是同一个意思。
const DOT: [u8; 4] = [0xF5, 0x9E, 0x0B, 0xFF];

/// 任务栏角标的边长。Windows 按 16×16 显示。
pub const OVERLAY_SIZE: u32 = 16;

/// Windows 托盘提示的上限：`NOTIFYICONDATAW::szTip` 是 128 个 UTF-16 单位，含结尾的 0。
const TOOLTIP_MAX_UTF16: usize = 127;

/// 在图标右下角盖一个实心圆点，交回新的 RGBA。
///
/// `base` 的长度和宽高对不上时原样交回：宁可没有点，也不能越界或交出一张花掉的图标。
pub fn badge_rgba(base: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut out = base.to_vec();
    if !fits(base, width, height) {
        return out;
    }
    // 直径取短边的 46%：16×16 的托盘图标上是 7 像素，看得见，也不把图标盖没
    let r = (width.min(height) as f32 * 0.46 / 2.0).max(1.0);
    paint_dot(
        &mut out,
        width,
        height,
        width as f32 - r,
        height as f32 - r,
        r,
    );
    out
}

/// 任务栏角标：透明底上一个占满的圆点。
pub fn overlay_rgba() -> Vec<u8> {
    let s = OVERLAY_SIZE;
    let mut out = vec![0u8; (s * s * 4) as usize];
    let r = s as f32 / 2.0;
    paint_dot(&mut out, s, s, r, r, r);
    out
}

fn fits(rgba: &[u8], width: u32, height: u32) -> bool {
    width > 0 && height > 0 && rgba.len() as u64 == u64::from(width) * u64::from(height) * 4
}

/// 按像素中心到圆心的距离填色。不做抗锯齿：16 像素上糊一圈半透明反而发灰。
fn paint_dot(rgba: &mut [u8], width: u32, height: u32, cx: f32, cy: f32, r: f32) {
    for y in 0..height {
        for x in 0..width {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            if dx * dx + dy * dy <= r * r {
                let i = ((y * width + x) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&DOT);
            }
        }
    }
}

/// 托盘提示：第一行是平时的标题，有原因时第二行写原因。
///
/// 自己截到上限以内：超长的提示交给系统，有的版本整条不显示。按 UTF-16 单位数截，
/// 不拆开代理对，截过的以「…」结尾。原因里的换行换成空格，托盘提示里多行只会被吃掉。
pub fn tooltip_text(title: &str, reason: Option<&str>) -> String {
    let Some(reason) = reason.map(str::trim).filter(|r| !r.is_empty()) else {
        return title.to_string();
    };
    let one_line = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_utf16(&format!("{title}\n{one_line}"), TOOLTIP_MAX_UTF16)
}

fn truncate_utf16(text: &str, max: usize) -> String {
    if text.encode_utf16().count() <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 1; // 给结尾的「…」留一个单位
    for ch in text.chars() {
        let n = ch.len_utf16();
        if used + n > max {
            break;
        }
        used += n;
        out.push(ch);
    }
    out.push('…');
    out
}

/// 各仓库现在被挡下的原因，汇总成一条。
#[derive(Debug, Default)]
pub struct Blocked {
    /// 键是归一后的路径，值是打开时的路径和原因
    repos: BTreeMap<String, (String, String)>,
    sent: Option<String>,
}

impl Blocked {
    /// 报上所有仓库现在的原因。要改提醒时返回（新的文字，要不要闪）。
    ///
    /// 只在多了一件事时闪：新的仓库被挡下，或同一个仓库换了原因。汇总文字没变也可能要闪：
    /// 几个仓库同时被挡下时只写名字，其中一个换了原因看不出来。
    pub fn update(
        &mut self,
        now: impl IntoIterator<Item = (String, String)>,
    ) -> Option<(Option<String>, bool)> {
        let repos: BTreeMap<_, _> = now
            .into_iter()
            .map(|(path, why)| (path, why.trim().to_string()))
            .filter(|(_, why)| !why.is_empty())
            .map(|(path, why)| (normalize(&path), (path, why)))
            .collect();
        let flash = repos
            .iter()
            .any(|(key, (_, why))| self.repos.get(key).is_none_or(|(_, old)| old != why));
        self.repos = repos;
        let next = self.describe();
        if next == self.sent && !flash {
            return None;
        }
        self.sent.clone_from(&next);
        Some((next, flash))
    }

    /// 托盘提示放不下几条原因：几个仓库时只写名字，具体的点开窗口看。
    fn describe(&self) -> Option<String> {
        let repos: Vec<_> = self.repos.values().collect();
        match repos.as_slice() {
            [] => None,
            [(path, why)] => Some(format!("{} 没有自动跟进：{why}", basename(path))),
            _ => {
                let names: Vec<_> = repos.iter().map(|(path, _)| self.name(path)).collect();
                Some(format!(
                    "{} 个仓库没有自动跟进：{}",
                    names.len(),
                    names.join("、")
                ))
            }
        }
    }

    /// 同名的（同一个工程的几份工作副本）多带一级目录，分得出是哪个。
    fn name(&self, path: &str) -> String {
        let short = basename(path);
        let same = |p: &str| basename(p).to_lowercase() == short.to_lowercase();
        if self.repos.values().filter(|(p, _)| same(p)).count() < 2 {
            return short.to_string();
        }
        let parts: Vec<_> = path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
        parts[parts.len().saturating_sub(2)..].join("/")
    }
}

/// 现在挂着的提醒，以及「该闪还没闪」的那一次。
///
/// 窗口外的东西（任务栏按钮、托盘）不会自己记住这些：藏到托盘再显示时任务栏按钮是重建的、角标没了
/// （独立 review 第 4 条）；被挡下时窗口恰好在前台，不闪，之后人切走也不会再闪（第 6 条）。
/// 所以这里自己记一份，在窗口显示、失焦时补上。
#[derive(Debug, Default, PartialEq)]
pub struct Attention {
    reason: Option<String>,
    pending_flash: bool,
}

impl Attention {
    /// 换成新的提醒，交回这一刻要不要闪。
    ///
    /// 窗口在前台时不闪（人正看着横幅），记成待闪，等失焦再闪。不带 `flash` 的更新（别的仓库撤掉了，
    /// 剩下的那条不是新的事）不动待闪标记。撤掉时连待闪一起清。
    pub fn set(&mut self, reason: Option<String>, flash: bool, focused: bool) -> bool {
        self.reason = reason;
        if self.reason.is_none() {
            self.pending_flash = false;
            return false;
        }
        if !flash {
            return false;
        }
        self.pending_flash = focused;
        !focused
    }

    /// 窗口失焦：有待闪的就这时闪，只闪一次。
    pub fn on_blur(&mut self) -> bool {
        let flash = self.pending_flash && self.reason.is_some();
        self.pending_flash = false;
        flash
    }

    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * width + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    #[test]
    fn badge_paints_the_bottom_right_corner_and_leaves_the_rest_alone() {
        let base = vec![7u8; 32 * 32 * 4];
        let out = badge_rgba(&base, 32, 32);
        assert_eq!(out.len(), base.len());
        // 圆心附近是点
        assert_eq!(pixel(&out, 32, 24, 24), DOT);
        // 左上、右上、左下都没动
        for (x, y) in [(0, 0), (31, 0), (0, 31), (8, 8)] {
            assert_eq!(pixel(&out, 32, x, y), [7, 7, 7, 7], "({x}, {y})");
        }
        // 圆的外接方形的角在圆外：点是圆的，不是方块
        assert_eq!(pixel(&out, 32, 17, 17), [7, 7, 7, 7]);
    }

    #[test]
    fn badge_is_visible_on_a_16px_tray_icon() {
        let base = vec![0u8; 16 * 16 * 4];
        let out = badge_rgba(&base, 16, 16);
        let painted = out.chunks(4).filter(|p| *p == DOT).count();
        // 16×16 = 256 像素里圆点占三十几个：看得见，也没盖掉大半个图标
        assert!((20..=60).contains(&painted), "画了 {painted} 个像素");
    }

    #[test]
    fn badge_returns_the_input_when_the_size_does_not_match() {
        let base = vec![1u8; 10];
        assert_eq!(badge_rgba(&base, 16, 16), base);
        assert_eq!(badge_rgba(&[], 0, 0), Vec::<u8>::new());
        assert_eq!(badge_rgba(&base, 0, 16), base);
    }

    #[test]
    fn badge_handles_non_square_icons() {
        let base = vec![0u8; 20 * 10 * 4];
        let out = badge_rgba(&base, 20, 10);
        assert_eq!(out.len(), base.len());
        // 右下角有点，左边没有
        assert_eq!(pixel(&out, 20, 17, 7), DOT);
        assert_eq!(pixel(&out, 20, 2, 7), [0, 0, 0, 0]);
    }

    #[test]
    fn overlay_is_a_dot_on_a_transparent_canvas() {
        let out = overlay_rgba();
        assert_eq!(out.len(), (OVERLAY_SIZE * OVERLAY_SIZE * 4) as usize);
        assert_eq!(pixel(&out, OVERLAY_SIZE, 8, 8), DOT);
        assert_eq!(pixel(&out, OVERLAY_SIZE, 0, 0), [0, 0, 0, 0]);
        assert_eq!(pixel(&out, OVERLAY_SIZE, 15, 15), [0, 0, 0, 0]);
    }

    #[test]
    fn tooltip_without_a_reason_is_the_plain_title() {
        assert_eq!(tooltip_text("jkk 0.8.3", None), "jkk 0.8.3");
        assert_eq!(tooltip_text("jkk 0.8.3", Some("")), "jkk 0.8.3");
        assert_eq!(tooltip_text("jkk 0.8.3", Some("  \n ")), "jkk 0.8.3");
    }

    #[test]
    fn tooltip_puts_the_reason_on_a_second_line_and_flattens_newlines() {
        assert_eq!(
            tooltip_text("jkk", Some("ProjA：没有自动跟进\n  重放有冲突")),
            "jkk\nProjA：没有自动跟进 重放有冲突"
        );
    }

    #[test]
    fn tooltip_is_cut_to_the_windows_limit_in_utf16_units() {
        let long = "路径".repeat(200);
        let text = tooltip_text("jkk", Some(&long));
        assert_eq!(text.encode_utf16().count(), TOOLTIP_MAX_UTF16);
        assert!(text.ends_with('…'));
        assert!(text.starts_with("jkk\n路径"));
    }

    #[test]
    fn tooltip_never_splits_a_surrogate_pair() {
        // 每个 emoji 是 2 个 UTF-16 单位：截断点落在一对中间时整个丢掉
        let long = "😀".repeat(100);
        let text = tooltip_text("ab", Some(&long));
        assert!(text.encode_utf16().count() <= TOOLTIP_MAX_UTF16);
        assert!(text.ends_with('…'));
        // 能无损转回来就说明没有落单的代理项
        assert_eq!(
            String::from_utf16(&text.encode_utf16().collect::<Vec<_>>()).unwrap(),
            text
        );
    }

    #[test]
    fn a_reason_exactly_at_the_limit_is_not_cut() {
        let reason = "a".repeat(TOOLTIP_MAX_UTF16 - "jkk\n".len());
        let text = tooltip_text("jkk", Some(&reason));
        assert_eq!(text.encode_utf16().count(), TOOLTIP_MAX_UTF16);
        assert!(!text.ends_with('…'));
    }

    fn on(reason: &str) -> Option<String> {
        Some(reason.to_string())
    }

    #[test]
    fn a_new_reason_flashes_at_once_when_the_window_is_in_the_background() {
        let mut a = Attention::default();
        assert!(a.set(on("冲突"), true, false));
        assert_eq!(a.reason(), Some("冲突"));
        // 已经闪过，失焦不再闪
        assert!(!a.on_blur());
    }

    #[test]
    fn a_new_reason_while_focused_waits_and_flashes_on_blur_once() {
        let mut a = Attention::default();
        assert!(!a.set(on("冲突"), true, true));
        assert!(a.on_blur());
        assert!(!a.on_blur(), "只补闪一次");
    }

    #[test]
    fn clearing_drops_the_pending_flash() {
        let mut a = Attention::default();
        a.set(on("冲突"), true, true);
        assert!(!a.set(None, false, true));
        assert_eq!(a.reason(), None);
        assert!(!a.on_blur());
    }

    #[test]
    fn an_update_without_flash_keeps_a_pending_flash() {
        // 另一个仓库撤掉了，剩下那条原样留着：之前欠的那次闪还要补
        let mut a = Attention::default();
        a.set(on("2 个仓库"), true, true);
        assert!(!a.set(on("ProjA 没有自动跟进：冲突"), false, true));
        assert!(a.on_blur());
    }

    #[test]
    fn an_update_without_flash_never_flashes() {
        let mut a = Attention::default();
        assert!(!a.set(on("x"), false, false));
        assert!(!a.on_blur());
    }

    #[test]
    fn a_later_background_flash_clears_the_pending_one() {
        let mut a = Attention::default();
        a.set(on("a"), true, true);
        assert!(a.set(on("b"), true, false));
        assert!(!a.on_blur(), "后台那次已经闪过，失焦不再补");
    }

    fn at(list: &[(&str, &str)]) -> Vec<(String, String)> {
        let own = |(p, w): &(&str, &str)| (p.to_string(), w.to_string());
        list.iter().map(own).collect()
    }

    #[test]
    fn one_blocked_repo_says_why_and_flashes_once() {
        let mut b = Blocked::default();
        assert_eq!(b.update(at(&[("C:/wc/ProjA", " ")])), None);
        let said = Some("ProjA 没有自动跟进：冲突".to_string());
        assert_eq!(b.update(at(&[("C:/wc/ProjA", "冲突")])), Some((said, true)));
        assert_eq!(b.update(at(&[("C:/wc/ProjA", "冲突")])), None);
        // 换了原因是一件新的事
        let said = Some("ProjA 没有自动跟进：断网".to_string());
        assert_eq!(b.update(at(&[("C:/wc/ProjA", "断网")])), Some((said, true)));
        assert_eq!(b.update(at(&[])), Some((None, false)));
        assert_eq!(b.update(at(&[])), None);
    }

    #[test]
    fn several_blocked_repos_are_named_and_what_is_left_does_not_flash() {
        let mut b = Blocked::default();
        let both = Some("2 个仓库没有自动跟进：ProjA、ProjB".to_string());
        let two = |why: &str| at(&[("C:/a/ProjA", why), ("C:/b/ProjB", "y")]);
        assert_eq!(b.update(two("x")), Some((both.clone(), true)));
        // 汇总文字没变，也是一件新的事
        assert_eq!(b.update(two("z")), Some((both, true)));
        let left = Some("ProjB 没有自动跟进：y".to_string());
        assert_eq!(b.update(at(&[("C:/b/ProjB", "y")])), Some((left, false)));
    }

    #[test]
    fn repos_with_the_same_name_show_their_parent() {
        let mut b = Blocked::default();
        let said = b.update(at(&[("D:/trunk/ProjA", "x"), ("D:\\fix\\ProjA", "y")]));
        let text = said.unwrap().0.unwrap();
        assert!(
            text.contains("trunk/ProjA") && text.contains("fix/ProjA"),
            "{text}"
        );
    }
}
