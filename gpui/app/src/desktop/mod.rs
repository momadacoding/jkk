//! 窗口外面的东西：托盘、关窗进托盘、全局快捷键、任务栏提醒、第二次启动。规则在 `jkk_view::desktop`，
//! 系统接口在 `windows.rs`；别的平台上这些都没有。

mod events;
#[cfg(windows)]
mod windows;

use std::rc::Rc;

use gpui_kit::*;
use jkk_view::desktop::attention::{Attention, Blocked};
use jkk_view::desktop::{shortcut, should_hide, WindowState};

use crate::shell::Shell;
use crate::single_instance::Handover;
use crate::{prefs_file, startup};
pub use events::{channel, Sender};
use jkk_core::engine::app_settings;

/// 从窗口外面来的事。
#[derive(Debug, Clone)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Event {
    /// 点了托盘
    Show,
    /// 按了全局快捷键
    Toggle,
    Quit,
    /// 又启动了一次
    Started(Handover),
}

/// 系统那一侧。除了 `hide`，都不能在更新界面的途中调：它们会马上派消息给窗口，窗口又要用界面的状态。
pub trait Native {
    /// 托盘图标建出来了没有。没有时关窗只能直接退出，不然窗口就找不回来了。
    fn tray(&self) -> bool;
    fn register(&self, shortcut: &str) -> Result<(), String>;
    fn unregister(&self, shortcut: &str) -> Result<(), String>;
    fn window(&self) -> WindowState;
    fn show(&self);
    fn hide(&self);
    /// 任务栏按钮闪到窗口拿到焦点为止；false 是停下。
    fn flash(&self, on: bool);
    /// 托盘图标、托盘提示、任务栏角标。
    fn mark(&self, title: &str, reason: Option<&str>);
    /// 退出前收掉托盘图标，不然它要等鼠标划过才消失。
    fn close(&self);
    /// 正按着 AltGr。
    fn alt_gr(&self) -> bool;
}

pub struct Desktop {
    native: Rc<dyn Native>,
    /// 真正注册着的快捷键
    registered: Option<String>,
    /// 存着的快捷键为什么没注册上
    problem: Option<String>,
    /// 设置框正在录快捷键
    pub recording: bool,
    blocked: Blocked,
    attention: Attention,
}

impl Global for Desktop {}

impl Desktop {
    pub fn new(native: Rc<dyn Native>) -> Self {
        Desktop {
            native,
            registered: None,
            problem: None,
            recording: false,
            blocked: Blocked::default(),
            attention: Attention::default(),
        }
    }

    pub fn has_tray(&self) -> bool {
        self.native.tray()
    }

    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    pub fn alt_gr(&self) -> bool {
        self.native.alt_gr()
    }

    fn try_register(&self, text: &str) -> Result<(), String> {
        if !shortcut::has_modifier(text) {
            return Err(format!(
                "快捷键「{text}」至少要带 Ctrl、Alt 或 Win 中的一个"
            ));
        }
        self.native.register(text).map_err(|e| {
            format!(
                "快捷键「{text}」注册失败，可能被别的程序占用了（正式版 jkk 开着时也会这样）：{e}"
            )
        })
    }

    /// 启动时注册存着的那个。注册不上只记下原因，设置框里看得到。
    pub fn start(&mut self, wanted: Option<&str>) {
        let Some(text) = wanted else { return };
        match self.try_register(text) {
            Ok(()) => self.registered = Some(text.to_string()),
            Err(e) => {
                log::warn!("{e}");
                self.problem = Some(e);
            }
        }
    }

    /// 换快捷键，再存设置。哪一步没成都回到原样：不然存着的和生效的就不是同一个了。
    /// 要的就是本来存着的 `stored` 时，注册不上也照样存：人没有换快捷键，不该挡住别的设置。
    pub fn change(
        &mut self,
        wanted: Option<&str>,
        stored: Option<&str>,
        save: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let old = self.registered.clone();
        let same = old.as_deref() == wanted;
        let mut problem = None;
        if !same {
            if let Some(old) = &old {
                // 旧的还挂着就再注册新的，两个都能呼出
                let undone = self.native.unregister(old);
                undone.map_err(|e| format!("原来的快捷键注销不掉：{e}"))?;
                self.registered = None;
            }
            if let Some(new) = wanted {
                match self.try_register(new) {
                    Ok(()) => self.registered = Some(new.to_string()),
                    Err(e) if wanted == stored => problem = Some(e),
                    Err(e) => {
                        self.put_back(old);
                        return Err(e);
                    }
                }
            }
        }
        if let Err(e) = save() {
            if !same {
                if let Some(new) = self.registered.take() {
                    if let Err(e) = self.native.unregister(&new) {
                        log::warn!("没存成，新快捷键又注销不掉：{e}");
                    }
                }
                self.put_back(old);
            }
            return Err(e);
        }
        self.problem = problem;
        Ok(())
    }

    /// 启动时就没注册上的不再试，原来的原因留着。
    fn put_back(&mut self, old: Option<String>) {
        let Some(old) = old else { return };
        match self.native.register(&old) {
            Ok(()) => self.registered = Some(old),
            Err(_) => {
                self.problem = Some("原来的快捷键也没能恢复，现在没有生效的快捷键".to_string());
            }
        }
    }

    /// 关窗时藏起来还是退出。每次现读设置：正式版也会改这一项。
    fn stays_in_tray(&self) -> bool {
        let setting = prefs_file::settings().map(|p| app_settings::load_from(&p));
        self.has_tray() && setting.is_some_and(|s| s.close_to_tray)
    }
}

/// 出了这次更新再调系统接口，见 [`Native`]。
fn later(cx: &mut App, act: impl FnOnce(&dyn Native) + 'static) {
    let Some(desktop) = cx.try_global::<Desktop>() else {
        return;
    };
    let native = desktop.native.clone();
    cx.spawn(async move |_| act(&*native)).detach();
}

/// 各仓库的自动跟进现在为什么被挡下。
pub fn blocked(now: Vec<(String, String)>, cx: &mut App) {
    if !cx.has_global::<Desktop>() {
        return;
    }
    let desktop = cx.global_mut::<Desktop>();
    let Some((reason, flash)) = desktop.blocked.update(now) else {
        return;
    };
    let focused = desktop.native.window().focused;
    let flash = desktop.attention.set(reason.clone(), flash, focused);
    later(cx, move |native| {
        native.mark(&startup::title(), reason.as_deref());
        if flash || reason.is_none() {
            native.flash(flash);
        }
    });
}

/// 窗口失去焦点：被挡下时人正看着窗口、没闪的，这时补上。
pub fn on_blur(cx: &mut App) {
    if cx.has_global::<Desktop>() && cx.global_mut::<Desktop>().attention.on_blur() {
        later(cx, |native| native.flash(true));
    }
}

/// 窗口开出来之后调。`listen` 开始听第二次启动。
pub fn start(
    window: AnyWindowHandle,
    shell: WeakEntity<Shell>,
    native: Option<Rc<dyn Native>>,
    mut events: events::Receiver,
    cx: &mut App,
) {
    if let Some(native) = &native {
        install(native.clone(), cx);
    }
    let closing = shell.clone();
    let _ = window.update(cx, |_, window, cx| {
        window.on_window_should_close(cx, move |_, cx| should_close(&closing, cx));
    });
    // 托盘没装上也要听：第二次启动交过来就退出了，这里不理就等于没反应
    cx.spawn(async move |cx| {
        while let Some(event) = events.next().await {
            match event {
                Event::Quit => {
                    let may = shell.update(cx, |shell, cx| shell.may_quit(cx));
                    if may.unwrap_or(true) {
                        cx.update(|cx| cx.quit());
                    } else {
                        // 原因写在窗口里
                        show(window, native.as_deref(), cx);
                    }
                }
                Event::Show => show(window, native.as_deref(), cx),
                Event::Toggle => {
                    let Some(native) = native.as_deref() else {
                        continue;
                    };
                    let recording = cx.update(|cx| cx.global::<Desktop>().recording);
                    if should_hide(native.window(), recording) {
                        native.hide();
                    } else {
                        show(window, Some(native), cx);
                    }
                }
                Event::Started(handover) => {
                    show(window, native.as_deref(), cx);
                    let _ = window.update(cx, |_, window, cx| {
                        let _ = shell.update(cx, |shell, cx| shell.started(handover, window, cx));
                    });
                }
            }
        }
    })
    .detach();
}

/// 点了窗口的关闭：能藏进托盘就藏，藏不了的真关，除非正在建库。
fn should_close(shell: &WeakEntity<Shell>, cx: &mut App) -> bool {
    if let Some(desktop) = cx.try_global::<Desktop>() {
        if desktop.stays_in_tray() {
            desktop.native.hide();
            return false;
        }
    }
    let may = shell.update(cx, |shell, cx| shell.may_quit(cx));
    may.unwrap_or(true)
}

fn install(native: Rc<dyn Native>, cx: &mut App) {
    let mut desktop = Desktop::new(native);
    let settings = prefs_file::settings().map(|p| app_settings::load_from(&p));
    desktop.start(settings.unwrap_or_default().show_shortcut.as_deref());
    cx.set_global(desktop);
    cx.on_app_quit(|cx| {
        if let Some(desktop) = cx.try_global::<Desktop>() {
            desktop.native.close();
        }
        async {}
    })
    .detach();
}

fn show(window: AnyWindowHandle, native: Option<&dyn Native>, cx: &mut AsyncApp) {
    if let Some(native) = native {
        native.show();
    }
    // GPUI 知道怎么把窗口抢到前台
    let _ = window.update(cx, |_, window, _| window.activate_window());
    // 藏起来时任务栏按钮没了，再出来的是新的，角标要重新挂
    let reason = cx.update(|cx| {
        let desktop = cx.try_global::<Desktop>()?;
        desktop.attention.reason().map(str::to_string)
    });
    if let (Some(native), true) = (native, reason.is_some()) {
        native.mark(&startup::title(), reason.as_deref());
    }
}

/// 建托盘、装快捷键。`None`：这个平台上没有。
#[cfg(windows)]
pub fn native(events: &Sender) -> Option<Rc<dyn Native>> {
    match windows::System::new(events) {
        Ok(native) => Some(Rc::new(native)),
        Err(e) => {
            log::warn!("托盘和快捷键没有装上：{e}");
            None
        }
    }
}

#[cfg(not(windows))]
pub fn native(_: &Sender) -> Option<Rc<dyn Native>> {
    None
}

#[cfg(test)]
pub mod tests {
    use super::{Desktop, Native, WindowState};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// 假的系统：记下调了什么。
    #[derive(Default)]
    pub struct Fake {
        pub taken: RefCell<Vec<String>>,
        pub on: RefCell<Vec<String>>,
        pub front: Cell<bool>,
        pub hidden: Cell<bool>,
        pub flashes: Cell<u32>,
        pub reason: RefCell<Option<String>>,
        pub no_tray: Cell<bool>,
    }

    impl Native for Fake {
        fn tray(&self) -> bool {
            !self.no_tray.get()
        }
        fn register(&self, shortcut: &str) -> Result<(), String> {
            if self.taken.borrow().iter().any(|t| t == shortcut) {
                return Err("被占了".into());
            }
            self.on.borrow_mut().push(shortcut.to_string());
            Ok(())
        }
        fn unregister(&self, shortcut: &str) -> Result<(), String> {
            self.on.borrow_mut().retain(|s| s != shortcut);
            Ok(())
        }
        fn window(&self) -> WindowState {
            WindowState {
                visible: !self.hidden.get(),
                minimized: false,
                focused: self.front.get(),
            }
        }
        fn show(&self) {
            self.hidden.set(false);
            self.front.set(true);
        }
        fn hide(&self) {
            self.hidden.set(true);
            self.front.set(false);
        }
        fn flash(&self, on: bool) {
            self.flashes.set(self.flashes.get() + u32::from(on));
        }
        fn mark(&self, _: &str, reason: Option<&str>) {
            self.reason.replace(reason.map(str::to_string));
        }
        fn close(&self) {}
        fn alt_gr(&self) -> bool {
            false
        }
    }

    fn on(fake: &Fake) -> Vec<String> {
        fake.on.borrow().clone()
    }

    #[test]
    fn a_taken_shortcut_leaves_the_old_one_working() {
        let fake = Rc::new(Fake::default());
        fake.taken.borrow_mut().push("Ctrl+F1".into());
        let mut d = Desktop::new(fake.clone());
        d.start(Some("Ctrl+Alt+J"));
        let saved = Cell::new(false);
        let save = || {
            saved.set(true);
            Ok(())
        };
        let old = Some("Ctrl+Alt+J");
        assert!(d.change(Some("Ctrl+F1"), old, save).is_err());
        assert!(!saved.get());
        assert_eq!(on(&fake), ["Ctrl+Alt+J"]);

        assert_eq!(d.change(Some("Ctrl+F2"), old, || Ok(())), Ok(()));
        assert_eq!(on(&fake), ["Ctrl+F2"]);
        // 没存成也要换回来
        let old = Some("Ctrl+F2");
        assert!(d.change(None, old, || Err("写不进去".into())).is_err());
        assert_eq!(on(&fake), ["Ctrl+F2"]);
        assert_eq!(d.change(None, old, || Ok(())), Ok(()));
        assert!(on(&fake).is_empty());
    }

    #[test]
    fn a_shortcut_taken_at_startup_is_explained_until_it_is_changed() {
        let fake = Rc::new(Fake::default());
        fake.taken.borrow_mut().push("Ctrl+Alt+J".into());
        let mut d = Desktop::new(fake.clone());
        d.start(Some("Ctrl+Alt+J"));
        assert!(d.problem().is_some_and(|p| p.contains("Ctrl+Alt+J")));
        // 手改成单键的不去注册
        let mut bare = Desktop::new(fake.clone());
        bare.start(Some("J"));
        assert!(bare.problem().is_some());
        assert!(on(&fake).is_empty());

        let old = Some("Ctrl+Alt+J");
        assert_eq!(d.change(Some("Ctrl+F2"), old, || Ok(())), Ok(()));
        assert_eq!(d.problem(), None);
    }

    /// 正式版开着、占着同一个快捷键时，别的设置也要存得进去。
    #[test]
    fn a_taken_shortcut_that_was_not_changed_does_not_stop_the_save() {
        let fake = Rc::new(Fake::default());
        fake.taken.borrow_mut().push("Ctrl+Alt+J".into());
        let mut d = Desktop::new(fake.clone());
        let kept = Some("Ctrl+Alt+J");
        d.start(kept);
        let saved = Cell::new(false);
        let save = || {
            saved.set(true);
            Ok(())
        };
        assert_eq!(d.change(kept, kept, save), Ok(()));
        assert!(saved.get());
        assert!(d.problem().is_some(), "没生效的原因还要看得到");

        // 占着的那个退出之后再存一次，就注册上了
        fake.taken.borrow_mut().clear();
        assert_eq!(d.change(kept, kept, || Ok(())), Ok(()));
        assert_eq!(on(&fake), ["Ctrl+Alt+J"]);
        assert_eq!(d.problem(), None);
    }
}
