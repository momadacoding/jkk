//! diff 开关存在哪里，以及从同一个目录读应用设置。
//!
//! 与 Tauri 版同一个配置目录（迁移设计「配置文件位置不变」）：发布版 `com.momadacoding.jkk`，
//! 开发版 `com.momadacoding.jkk.dev`，开发时不碰安装版的配置。
//! 读写失败都不报错：开关记不住可以接受，diff 面板因此打不开不行。

use jkk_core::engine::app_settings;
use jkk_view::diff::prefs::DiffPrefs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const APP_DIR: &str = if cfg!(debug_assertions) {
    "com.momadacoding.jkk.dev"
} else {
    "com.momadacoding.jkk"
};

#[cfg(test)]
thread_local! {
    /// 测试各用各的临时目录。没设时当作没有配置目录：测试决不能读写用户真的配置
    pub static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn config_dir() -> Option<PathBuf> {
    TEST_DIR.with_borrow(Clone::clone)
}

/// 各平台的用户配置目录，取值与 Tauri 的 `config_dir()` 相同。
#[cfg(not(test))]
fn config_dir() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if cfg!(windows) {
        var("APPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|home| home.join(".config")))
    }
}

pub fn path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(APP_DIR).join("diffPrefs.json"))
}

/// 外部工具的配置，与正式版共用。
pub fn external_tools() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(APP_DIR).join("externalTools.json"))
}

/// 自定义命令，与正式版共用。
pub fn custom_commands() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(APP_DIR).join("customCommands.json"))
}

/// 应用设置，与正式版共用。
pub fn settings() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(APP_DIR).join("settings.json"))
}

/// 开着哪些仓库。
pub fn session() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(APP_DIR).join("gpuiSession.json"))
}

/// 正式版记的那一份，只读。
pub fn stable_session() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(APP_DIR).join("session.json"))
}

/// 自动 Fetch 的间隔，关着时为 None。
pub fn auto_fetch_interval() -> Option<Duration> {
    let settings = app_settings::load_from(&settings()?);
    settings
        .auto_fetch
        .then(|| Duration::from_secs(u64::from(settings.auto_fetch_minutes) * 60))
}

/// 详情放在哪。只有 GPUI 版有这个开关，单独一个文件，正式版不会读到。
fn layout_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(APP_DIR).join("gpuiLayout.json"))
}

/// 用户把详情放到了下面还是右边；没选过时为 None，跟着窗口宽度走。
pub fn detail_below() -> Option<bool> {
    let raw = std::fs::read_to_string(layout_path()?).ok()?;
    raw.contains("\"detailBelow\":true")
        .then_some(true)
        .or_else(|| raw.contains("\"detailBelow\":false").then_some(false))
}

pub fn save_detail_below(below: bool) {
    write(
        layout_path().as_deref(),
        &format!("{{\"detailBelow\":{below}}}"),
    );
}

pub fn load(path: Option<&Path>) -> DiffPrefs {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|raw| DiffPrefs::parse(&raw))
        .unwrap_or_default()
}

pub fn save(path: Option<&Path>, prefs: DiffPrefs) {
    write(path, &prefs.to_json());
}

/// 先写旁边的临时文件再改名：写到一半退出也不会留下半份存档。
fn write(path: Option<&Path>, text: &str) {
    let Some(path) = path else { return };
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let written = std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, path));
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written
    };
    let _ = write();
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
mod tests {
    use super::*;

    #[test]
    fn saves_are_read_back_and_a_missing_file_is_the_default() {
        let dir = std::env::temp_dir().join(format!("jkk-prefs-{}", std::process::id()));
        let path = dir.join("nested").join("diffPrefs.json");
        assert_eq!(load(Some(&path)), DiffPrefs::default());
        let mut prefs = DiffPrefs {
            split: true,
            ..Default::default()
        };
        save(Some(&path), prefs);
        assert_eq!(load(Some(&path)), prefs);
        // 覆盖已有的，不留临时文件
        prefs.context_lines = 10;
        save(Some(&path), prefs);
        assert_eq!(load(Some(&path)), prefs);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn nowhere_to_save_is_not_an_error() {
        save(None, DiffPrefs::default());
        assert_eq!(load(None), DiffPrefs::default());
    }
}
