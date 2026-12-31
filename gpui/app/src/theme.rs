//! 配色与字体。照 2026-12-27 定稿的新界面（`docs/superpowers/specs/2026-12-27-gpui-redesign-design.md`）。
//!
//! 界面代码只用这里的名字，不直接写色值（下面有测试守着）。车道色在 jkk-view 的 `LANE_PALETTE`。
//! 6 位的是 0xRRGGBB，配 `rgb()`；名字带 `_BG` 且注明透明度的是 0xRRGGBBAA，配 `rgba()`。

/// 工具栏、分区标题：比主区深一档
pub const RAIL: u32 = 0x15181c;
/// 主区
pub const BG: u32 = 0x1b1f24;
/// 按钮、角标：比主区浅一档
pub const RAISED: u32 = 0x242a31;
pub const RAISED_HOVER: u32 = 0x303740;
/// 现在点不了的按钮：还看得出是按钮
pub const RAISED_OFF: u32 = 0x1f242a;
pub const BORDER: u32 = 0x2d343c;

/// 正文
pub const FG: u32 = 0xe7eaed;
/// 次要文字；选中行上的辅助文字也用它，`META` 在蓝底上不够清楚
pub const MID: u32 = 0xb0b8c0;
/// 辅助文字：作者、hash、日期、说明
pub const META: u32 = 0x97a1ab;
/// 点不了的图标
pub const DISABLED: u32 = 0x5b646e;

/// 强调色，取自应用图标
pub const ACCENT: u32 = 0x56c2f5;
pub const ACCENT_HOVER: u32 = 0x74cff8;
/// 强调色底上的字
pub const ON_ACCENT: u32 = 0x04202e;
/// 选中的行，17% 的强调色
pub const SELECTED_BG: u32 = 0x56c2f52b;
/// 上层文件夹被选中、动作会连带的行，8% 的强调色
pub const COVERED_BG: u32 = 0x56c2f514;
/// 悬停，6% 的白
pub const HOVER_BG: u32 = 0xffffff0f;

/// 命令窗口后面压暗的一层，45% 的黑
pub const SHADE_BG: u32 = 0x00000073;

pub const ADDED: u32 = 0x74d6a2;
pub const DELETED: u32 = 0xf79a96;
/// 已合并的 PR、改名和复制的文件
pub const MERGED: u32 = 0xcbb8fa;
/// 未提交的改动、要留意的事
pub const WARN: u32 = 0xecbc5c;
pub const WARN_BG: u32 = 0x363326;
pub const WARN_BORDER: u32 = 0x6b5c38;
pub const ERROR: u32 = 0xf58b86;

pub const TAG: u32 = 0xe2b851;
/// tag 标签的底，12% 的 `TAG`
pub const TAG_BG: u32 = 0xe2b8511f;
pub const TAG_BORDER: u32 = 0x7d6a3a;

/// 分支标签的底：车道色的 18%。再浓的话标签里的 PR 编号就不够清楚了
pub const PILL_TINT: f32 = 0.18;

pub const UI_FONT: &str = "Microsoft YaHei UI";
pub const MONO_FONT: &str = "Cascadia Mono";

#[cfg(test)]
mod tests {
    use super::*;
    use jkk_view::graph::paths::LANE_PALETTE;

    fn channels(c: u32) -> [f64; 3] {
        [16, 8, 0].map(|s| f64::from((c >> s) & 0xff) / 255.0)
    }

    /// 0xRRGGBBAA 叠在不透明的底色上。
    fn over(top: u32, bottom: u32) -> [f64; 3] {
        let a = f64::from(top & 0xff) / 255.0;
        let (t, b) = (channels(top >> 8), channels(bottom));
        [0, 1, 2].map(|i| t[i] * a + b[i] * (1.0 - a))
    }

    fn luminance(c: [f64; 3]) -> f64 {
        let [r, g, b] = c.map(|v| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// WCAG AA 的正文门槛。
    fn assert_readable(what: &str, text: u32, bg: [f64; 3]) {
        let got = contrast(channels(text), bg);
        assert!(got >= 4.5, "{what} 的对比度只有 {got:.2}");
    }

    #[test]
    fn the_solid_pill_of_the_current_branch_is_readable() {
        for lane in LANE_PALETTE {
            assert_readable(&format!("当前分支标签 {lane:06x}"), BG, channels(lane));
        }
    }

    #[test]
    fn text_is_readable_on_every_surface() {
        for bg in [RAIL, BG, RAISED, RAISED_OFF] {
            for text in [FG, MID, META] {
                assert_readable(&format!("{text:06x} 在 {bg:06x} 上"), text, channels(bg));
            }
        }
        for bg in [RAIL, BG] {
            for text in [ACCENT, ADDED, DELETED, MERGED, WARN, ERROR] {
                assert_readable(&format!("{text:06x} 在 {bg:06x} 上"), text, channels(bg));
            }
        }
        for text in [FG, META, ERROR] {
            assert_readable(&format!("{text:06x} 在横幅上"), text, channels(WARN_BG));
        }
        assert_readable("强调色按钮上的字", ON_ACCENT, channels(ACCENT));
        assert_readable("tag 标签", TAG, over(TAG_BG, BG));
    }

    #[test]
    fn selected_row_text_is_readable() {
        for text in [FG, MID, WARN] {
            assert_readable(
                &format!("{text:06x} 在选中行上"),
                text,
                over(SELECTED_BG, BG),
            );
        }
    }

    #[test]
    fn lane_colors_stand_out_from_the_background() {
        for (lane, color) in LANE_PALETTE.into_iter().enumerate() {
            assert_readable(&format!("第 {lane} 条线"), color, channels(BG));
        }
    }

    /// 分支标签的底是淡淡一层车道色，分支名和 PR 编号都写在上面。选中行再叠一层蓝。
    #[test]
    fn text_on_branch_pills_is_readable() {
        for lane in LANE_PALETTE {
            let tint = |bg: [f64; 3]| {
                let (l, a) = (channels(lane), f64::from(PILL_TINT));
                [0, 1, 2].map(|i| l[i] * a + bg[i] * (1.0 - a))
            };
            for bg in [channels(BG), over(SELECTED_BG, BG)] {
                for text in [FG, ADDED, MERGED] {
                    assert_readable(
                        &format!("{text:06x} 在 {lane:06x} 的标签上"),
                        text,
                        tint(bg),
                    );
                }
            }
        }
    }

    /// 色值散在各个文件里就没法统一换，所以只许写在这个文件里。
    #[test]
    fn colors_are_only_written_here() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut seen = 0;
        let mut left = vec![dir];
        while let Some(path) = left.pop() {
            if path.is_dir() {
                left.extend(std::fs::read_dir(path).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            if path.file_name().is_some_and(|n| n == "theme.rs") {
                continue;
            }
            seen += 1;
            let code = std::fs::read_to_string(&path).unwrap();
            for (ix, line) in code.lines().enumerate() {
                assert!(
                    !line.contains("rgb(0x") && !line.contains("rgba(0x"),
                    "{}:{} 直接写了色值，换成 theme 里的名字",
                    path.display(),
                    ix + 1
                );
            }
        }
        assert!(seen > 10, "没读到源文件，这条测试等于没跑");
    }
}
