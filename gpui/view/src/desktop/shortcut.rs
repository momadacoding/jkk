//! 全局快捷键的写法：存进 `settings.json` 的字符串与正式版一致，两边能读同一份。

/// 录制框里按下的一次键。
#[derive(Debug, Clone, Default)]
pub struct Pressed {
    /// GPUI 的键名：`j`、`1`、`f5`、`up`、`` ` ``
    pub key: String,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Windows 把 AltGr 报成 Ctrl + Alt。录下来的话，欧洲键盘就打不出 AltGr 字符了
    pub alt_gr: bool,
}

const NAMED: [(&str, &str); 24] = [
    ("space", "Space"),
    ("enter", "Enter"),
    ("backspace", "Backspace"),
    ("delete", "Delete"),
    ("insert", "Insert"),
    ("home", "Home"),
    ("end", "End"),
    ("pageup", "PageUp"),
    ("pagedown", "PageDown"),
    ("up", "ArrowUp"),
    ("down", "ArrowDown"),
    ("left", "ArrowLeft"),
    ("right", "ArrowRight"),
    ("`", "Backquote"),
    ("\\", "Backslash"),
    ("[", "BracketLeft"),
    ("]", "BracketRight"),
    (",", "Comma"),
    ("=", "Equal"),
    ("-", "Minus"),
    (".", "Period"),
    ("'", "Quote"),
    (";", "Semicolon"),
    ("/", "Slash"),
];

/// 按着 Shift 时 GPUI 给的是上档字符，换回那个键本来的字符（美式键盘）。
const SHIFTED: [(&str, &str); 21] = [
    ("!", "1"),
    ("@", "2"),
    ("#", "3"),
    ("$", "4"),
    ("%", "5"),
    ("^", "6"),
    ("&", "7"),
    ("*", "8"),
    ("(", "9"),
    (")", "0"),
    ("~", "`"),
    ("|", "\\"),
    ("{", "["),
    ("}", "]"),
    ("<", ","),
    ("+", "="),
    ("_", "-"),
    (">", "."),
    ("\"", "'"),
    (":", ";"),
    ("?", "/"),
];

/// 主键存成什么名字。不认识的返回 None。
fn key_name(key: &str) -> Option<String> {
    let key = SHIFTED
        .iter()
        .find(|(shifted, _)| *shifted == key)
        .map_or(key, |(_, plain)| plain);
    if let Some((_, name)) = NAMED.iter().find(|(k, _)| *k == key) {
        return Some((*name).to_string());
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase().to_string()),
        (Some('f'), Some(_)) => {
            let n: u8 = key[1..].parse().ok()?;
            (1..=24).contains(&n).then(|| format!("F{n}"))
        }
        _ => None,
    }
}

/// 把一次按键变成存下来的写法。修饰键顺序固定：先按哪个都是同一个字符串。
pub fn capture(p: &Pressed) -> Result<String, &'static str> {
    if p.alt_gr {
        return Err("不能用 AltGr，请用左 Ctrl + 左 Alt");
    }
    let name = key_name(&p.key).ok_or("不支持这个键，换一个试试")?;
    // 单键、只带 Shift 的注册成全局之后，在任何程序里都再也打不出那个字
    if !(p.ctrl || p.alt || p.win) {
        return Err("至少要带 Ctrl、Alt 或 Win 中的一个");
    }
    let mods = [
        (p.ctrl, "Ctrl"),
        (p.alt, "Alt"),
        (p.shift, "Shift"),
        (p.win, "Super"),
    ];
    let mut parts: Vec<&str> = mods.iter().filter(|(on, _)| *on).map(|(_, m)| *m).collect();
    parts.push(&name);
    Ok(parts.join("+"))
}

/// `settings.json` 能手改：注册之前先看至少带一个修饰键。
pub fn has_modifier(text: &str) -> bool {
    let parts: Vec<String> = text.split('+').map(|p| p.trim().to_lowercase()).collect();
    let (_, mods) = parts.split_last().unwrap_or((&parts[0], &[]));
    mods.iter().any(|m| {
        matches!(
            m.as_str(),
            "ctrl"
                | "control"
                | "alt"
                | "option"
                | "super"
                | "cmd"
                | "command"
                | "commandorcontrol"
                | "commandorctrl"
                | "cmdorctrl"
                | "cmdorcontrol"
        )
    })
}

/// 界面上的写法：Super 就是 Win 键。
pub fn display(text: Option<&str>) -> String {
    let Some(text) = text.filter(|t| !t.is_empty()) else {
        return "未设置".to_string();
    };
    let parts = text.split('+').map(|p| {
        if p.eq_ignore_ascii_case("super") {
            "Win"
        } else {
            p
        }
    });
    parts.collect::<Vec<_>>().join(" + ")
}

#[cfg(test)]
mod tests {
    use super::{capture, display, has_modifier, Pressed};

    fn ctrl(key: &str) -> Pressed {
        Pressed {
            key: key.into(),
            ctrl: true,
            ..Default::default()
        }
    }

    #[test]
    fn modifiers_come_in_a_fixed_order() {
        let all = Pressed {
            alt: true,
            shift: true,
            win: true,
            ..ctrl("f12")
        };
        assert_eq!(capture(&all).unwrap(), "Ctrl+Alt+Shift+Super+F12");
        let default = Pressed {
            alt: true,
            ..ctrl("j")
        };
        assert_eq!(
            capture(&default).unwrap(),
            jkk_core::engine::app_settings::DEFAULT_SHOW_SHORTCUT
        );
    }

    #[test]
    fn keys_get_the_names_the_shipping_version_stores() {
        for (key, name) in [
            ("`", "Backquote"),
            ("up", "ArrowUp"),
            ("space", "Space"),
            ("5", "5"),
            ("f24", "F24"),
        ] {
            assert_eq!(capture(&ctrl(key)).unwrap(), format!("Ctrl+{name}"));
        }
        // 按着 Shift 时键名变成了上档字符
        for (key, name) in [("!", "1"), ("?", "Slash"), ("+", "Equal")] {
            let shifted = Pressed {
                shift: true,
                ..ctrl(key)
            };
            assert_eq!(capture(&shifted).unwrap(), format!("Ctrl+Shift+{name}"));
        }
    }

    #[test]
    fn keys_that_would_break_typing_are_refused() {
        for key in ["tab", "escape", "ö", "f25", "f", "fn", ""] {
            let plain = Pressed {
                key: key.into(),
                ..Default::default()
            };
            assert!(capture(&plain).is_err(), "{key}");
        }
        for key in ["tab", "escape", "ö", "f25", "fn", ""] {
            assert!(capture(&ctrl(key)).is_err(), "{key}");
        }
        let shift = Pressed {
            key: "j".into(),
            shift: true,
            ..Default::default()
        };
        assert!(capture(&shift).is_err());
        let alt_gr = Pressed {
            alt: true,
            alt_gr: true,
            ..ctrl("q")
        };
        assert!(capture(&alt_gr).is_err());
    }

    #[test]
    fn a_hand_edited_shortcut_needs_a_modifier() {
        for ok in ["Ctrl+Alt+J", "super+F5", "CommandOrControl+J"] {
            assert!(has_modifier(ok), "{ok}");
        }
        for bad in ["J", "F5", "Shift+J", "", "Ctrl"] {
            assert!(!has_modifier(bad), "{bad}");
        }
    }

    #[test]
    fn super_is_shown_as_win() {
        assert_eq!(display(Some("Ctrl+Super+J")), "Ctrl + Win + J");
        assert_eq!(display(None), "未设置");
        assert_eq!(display(Some("")), "未设置");
    }
}
