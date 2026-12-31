//! 托盘、全局快捷键、任务栏的 Win32 实现。
#![allow(unsafe_code)] // 窗口的显示隐藏、任务栏角标只有 Win32 接口；每处都写了为什么安全

use std::cell::RefCell;
use std::str::FromStr as _;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use jkk_view::desktop::attention::{badge_rgba, overlay_rgba, tooltip_text, OVERLAY_SIZE};
use jkk_view::desktop::WindowState;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_RMENU};
use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIcon, DestroyIcon, EnumThreadWindows, FlashWindowEx, GetClassNameW, GetForegroundWindow,
    IsIconic, IsWindowVisible, ShowWindow, ShowWindowAsync, FLASHWINFO, FLASHW_STOP,
    FLASHW_TIMERNOFG, FLASHW_TRAY, SW_HIDE, SW_RESTORE, SW_SHOW,
};

use super::{Event, Native, Sender};
use crate::startup;

const ICON: &[u8] = include_bytes!("../../assets/tray-32.rgba");
const ICON_SIZE: u32 = 32;

pub struct System {
    hwnd: HWND,
    tray: RefCell<Option<TrayIcon>>,
    hotkeys: GlobalHotKeyManager,
}

impl System {
    /// 要在界面线程上、窗口开出来之后调。
    pub fn new(events: &Sender) -> Result<Self, String> {
        let hwnd = main_window().ok_or("找不到主窗口")?;
        let hotkeys = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
        let sender = events.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            // 松开不再算一次
            if e.state() == HotKeyState::Pressed {
                sender.send(Event::Toggle);
            }
        }));
        let tray = build_tray(events)
            .inspect_err(|e| log::warn!("托盘图标没有建出来，关窗会直接退出：{e}"));
        Ok(System {
            hwnd,
            tray: RefCell::new(tray.ok()),
            hotkeys,
        })
    }
}

fn build_tray(events: &Sender) -> Result<TrayIcon, String> {
    let show = MenuItem::new("显示主界面", true, None);
    let quit = MenuItem::new("退出", true, None);
    let menu = Menu::with_items(&[&show, &quit]).map_err(|e| e.to_string())?;
    let (sender, quit_id) = (events.clone(), quit.id().clone());
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        let quit = e.id == quit_id;
        sender.send(if quit { Event::Quit } else { Event::Show });
    }));
    let sender = events.clone();
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = e
        {
            sender.send(Event::Show);
        }
    }));
    TrayIconBuilder::new()
        .with_tooltip(startup::title())
        .with_icon(icon(false)?)
        .with_menu(Box::new(menu))
        // 左键直接回到主界面，菜单留给右键
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| e.to_string())
}

fn icon(dot: bool) -> Result<Icon, String> {
    let rgba = if dot {
        badge_rgba(ICON, ICON_SIZE, ICON_SIZE)
    } else {
        ICON.to_vec()
    };
    Icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE).map_err(|e| e.to_string())
}

/// 这个线程上 GPUI 开的窗口。应用只开一个。
fn main_window() -> Option<HWND> {
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> BOOL {
        let mut name = [0u16; 32];
        // SAFETY: 缓冲区的长度跟着切片一起传
        let len = unsafe { GetClassNameW(hwnd, &mut name) };
        let len = usize::try_from(len).unwrap_or(0);
        if String::from_utf16_lossy(&name[..len]) != "Zed::Window" {
            return true.into();
        }
        // SAFETY: 是下面那个局部变量的地址，枚举期间一直活着
        unsafe { *(found.0 as *mut HWND) = hwnd };
        false.into()
    }
    let mut found = HWND::default();
    // SAFETY: 回调只在这次调用期间用 `found`
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(each),
            LPARAM(&raw mut found as isize),
        );
    }
    (!found.is_invalid()).then_some(found)
}

// SAFETY（这一段里所有调用）：窗口句柄只当编号用，窗口没了时系统返回失败，不会出内存问题
impl Native for System {
    fn tray(&self) -> bool {
        self.tray.borrow().is_some()
    }

    fn register(&self, shortcut: &str) -> Result<(), String> {
        let key = HotKey::from_str(shortcut).map_err(|e| e.to_string())?;
        self.hotkeys.register(key).map_err(|e| e.to_string())
    }

    fn unregister(&self, shortcut: &str) -> Result<(), String> {
        let key = HotKey::from_str(shortcut).map_err(|e| e.to_string())?;
        self.hotkeys.unregister(key).map_err(|e| e.to_string())
    }

    fn window(&self) -> WindowState {
        unsafe {
            WindowState {
                visible: IsWindowVisible(self.hwnd).as_bool(),
                minimized: IsIconic(self.hwnd).as_bool(),
                focused: GetForegroundWindow() == self.hwnd,
            }
        }
    }

    fn show(&self) {
        unsafe {
            // 藏起来之前是最小化的，显示出来也还是最小化
            let minimized = IsIconic(self.hwnd).as_bool();
            let _ = ShowWindow(self.hwnd, if minimized { SW_RESTORE } else { SW_SHOW });
        }
    }

    /// 关窗的回调里也会调，那时界面正在更新：只排队，不当场派消息。
    fn hide(&self) {
        unsafe {
            let _ = ShowWindowAsync(self.hwnd, SW_HIDE);
        }
    }

    fn flash(&self, on: bool) {
        let info = FLASHWINFO {
            cbSize: size_of::<FLASHWINFO>() as u32,
            hwnd: self.hwnd,
            dwFlags: if on {
                FLASHW_TRAY | FLASHW_TIMERNOFG
            } else {
                FLASHW_STOP
            },
            uCount: if on { 4 } else { 0 },
            dwTimeout: 0,
        };
        unsafe {
            let _ = FlashWindowEx(&info);
        }
    }

    fn mark(&self, title: &str, reason: Option<&str>) {
        if let Some(tray) = &*self.tray.borrow() {
            let icon = icon(reason.is_some()).and_then(|icon| {
                tray.set_icon(Some(icon)).map_err(|e| e.to_string())?;
                let tip = tooltip_text(title, reason);
                tray.set_tooltip(Some(tip)).map_err(|e| e.to_string())
            });
            if let Err(e) = icon {
                log::warn!("改不了托盘图标：{e}");
            }
        }
        if let Err(e) = overlay(self.hwnd, reason.is_some()) {
            log::warn!("改不了任务栏角标：{e}");
        }
    }

    fn close(&self) {
        self.tray.take();
    }

    fn alt_gr(&self) -> bool {
        // 最高位是按着没有
        unsafe { GetKeyState(i32::from(VK_RMENU.0)) < 0 }
    }
}

fn overlay(hwnd: HWND, on: bool) -> windows::core::Result<()> {
    // SAFETY: GPUI 已经在界面线程上按 STA 初始化过 COM，再来一次只加计数；像素的长度与宽高对得上，
    // 掩码全 0（单色位图每行按 2 字节对齐）；角标由任务栏复制走，用完就销毁
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let bar: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
        bar.HrInit()?;
        if !on {
            return bar.SetOverlayIcon(hwnd, Default::default(), None);
        }
        let mut bgra = overlay_rgba();
        for p in bgra.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        let mask = [0u8; (OVERLAY_SIZE * OVERLAY_SIZE / 8) as usize];
        let size = OVERLAY_SIZE as i32;
        let icon = CreateIcon(None, size, size, 1, 32, mask.as_ptr(), bgra.as_ptr())?;
        let set = bar.SetOverlayIcon(hwnd, icon, windows::core::w!("有仓库没有自动跟进"));
        let _ = DestroyIcon(icon);
        set
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::desktop::channel;
    use std::time::{Duration, Instant};
    use windows::core::w;
    use windows::Win32::Foundation::{LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
        VK_F24, VK_LCONTROL, VK_LMENU,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, PeekMessageW, RegisterClassW,
        TranslateMessage, MSG, PM_REMOVE, SW_MINIMIZE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };

    extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }

    /// 处理消息，直到 `done` 或者等够了。
    fn pump(mut done: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            let mut msg = MSG::default();
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        Default::default()
                    },
                    ..Default::default()
                },
            },
        }
    }

    #[test]
    #[ignore = "会真的开窗口、建托盘图标、按快捷键，改了这个文件之后手动跑"]
    fn the_real_system_does_what_the_window_asks() {
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            lpszClassName: w!("Zed::Window"),
            ..Default::default()
        };
        let hwnd = unsafe {
            RegisterClassW(&class);
            let (name, style) = (w!("Zed::Window"), WS_OVERLAPPEDWINDOW);
            CreateWindowExW(
                Default::default(),
                name,
                w!("jkk 测试"),
                style,
                0,
                0,
                300,
                200,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        let (sender, mut events) = channel();
        let system = System::new(&sender).unwrap();
        assert_eq!(system.hwnd, hwnd);
        assert!(system.tray());

        system.show();
        assert!(pump(|| system.window().visible));
        system.hide();
        assert!(pump(|| !system.window().visible));
        // 最小化着藏起来的，呼出时要还原
        system.show();
        unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
        assert!(pump(|| system.window().minimized));
        system.show();
        assert!(pump(
            || system.window().visible && !system.window().minimized
        ));

        system.register("Ctrl+Alt+F24").unwrap();
        let other = GlobalHotKeyManager::new().unwrap();
        let same = HotKey::from_str("Ctrl+Alt+F24").unwrap();
        assert!(other.register(same).is_err(), "占着的快捷键不该再注册得上");
        let down = [VK_LCONTROL, VK_LMENU, VK_F24].map(|k| key(k, false));
        let up = [VK_F24, VK_LMENU, VK_LCONTROL].map(|k| key(k, true));
        unsafe {
            SendInput(&down, size_of::<INPUT>() as i32);
            SendInput(&up, size_of::<INPUT>() as i32);
        }
        let mut heard = None;
        pump(|| {
            heard = events.try_next();
            heard.is_some()
        });
        assert!(matches!(heard, Some(Event::Toggle)), "{heard:?}");
        assert!(!pump(|| events.try_next().is_some()), "松开不算第二次");
        system.unregister("Ctrl+Alt+F24").unwrap();
        other.register(same).unwrap();

        system.flash(true);
        system.mark("jkk", Some("ProjA 没有自动跟进：冲突"));
        overlay(hwnd, true).unwrap();
        system.mark("jkk", None);
        system.flash(false);
        system.close();
        assert!(!system.tray());
    }
}
