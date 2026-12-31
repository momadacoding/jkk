//! 窗口外面的东西（托盘、任务栏、全局快捷键、标题）的规则，不碰系统接口。
//! 移植自 Tauri 版的 `desktop.rs`、`attention.rs`、`build_info.rs` 与 `src/engine/{attention,appSettings}.ts`。

pub mod attention;
pub mod shortcut;
pub mod title;

/// 按下呼出快捷键时窗口的样子。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowState {
    pub visible: bool,
    pub minimized: bool,
    pub focused: bool,
}

/// 呼出快捷键是开关：窗口在前台就藏起来，其余情况（在托盘里、最小化、被别的窗口挡着）都呼出。
///
/// 最小化时 Windows 仍可能报可见、有焦点，不算在前台。设置框录快捷键期间只呼出：重录同一个组合时，
/// 系统会先把它当成全局快捷键派过来，窗口会当场消失。
pub fn should_hide(window: WindowState, recording: bool) -> bool {
    window.visible && !window.minimized && window.focused && !recording
}

#[cfg(test)]
mod tests {
    use super::{should_hide, WindowState};

    #[test]
    fn only_a_window_in_front_is_hidden() {
        let front = WindowState {
            visible: true,
            minimized: false,
            focused: true,
        };
        assert!(should_hide(front, false));
        assert!(!should_hide(front, true), "正在录快捷键");
        for other in [
            WindowState {
                visible: false,
                ..front
            },
            WindowState {
                minimized: true,
                ..front
            },
            WindowState {
                focused: false,
                ..front
            },
        ] {
            assert!(!should_hide(other, false), "{other:?}");
        }
    }
}
