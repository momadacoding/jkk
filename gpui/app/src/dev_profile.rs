//! 开发版头一次启动时，从安装版带过来外部工具和自定义命令的配置。移植自 Tauri 版的 `dev_profile.rs`。
//!
//! 会话和设置不带：会话会让开发版一启动就打开真实仓库；设置里有全局快捷键，两边会抢。

use std::path::Path;
use std::{fs, io};

const SEEDS: [&str; 2] = ["externalTools.json", "customCommands.json"];

/// 开发版的目录已经在了就不动，哪怕是空的：用户可能故意清空过。返回带过来几份。
pub fn seed(installed: &Path, dev: &Path) -> io::Result<usize> {
    let present: Vec<_> = SEEDS
        .iter()
        .filter(|f| installed.join(f).is_file())
        .collect();
    if dev.exists() || present.is_empty() {
        return Ok(0);
    }
    // 齐了再改名：只带过来一半的话，下次看到目录已经在，就再也不补了
    let staging = dev.with_extension("dev.seeding");
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    let copy = || -> io::Result<()> {
        fs::create_dir_all(&staging)?;
        for file in &present {
            fs::copy(installed.join(file), staging.join(file))?;
        }
        fs::rename(&staging, dev)
    };
    let copied = copy();
    if copied.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    copied.map(|()| present.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(std::path::PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let name = format!("jkk-gpui-seed-{}-{name}", std::process::id());
            let dir = Dir(std::env::temp_dir().join(name));
            fs::create_dir_all(dir.0.join("com.app")).unwrap();
            for file in ["externalTools.json", "session.json", "settings.json"] {
                fs::write(dir.0.join("com.app").join(file), file).unwrap();
            }
            dir
        }

        fn seed(&self) -> usize {
            seed(&self.0.join("com.app"), &self.0.join("com.app.dev")).unwrap()
        }

        fn files(&self) -> Vec<String> {
            let entries = fs::read_dir(self.0.join("com.app.dev")).unwrap();
            let name = |e: io::Result<fs::DirEntry>| e.unwrap().file_name().into_string().unwrap();
            entries.map(name).collect()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_tools_and_commands_come_over_and_only_once() {
        let dir = Dir::new("once");
        assert_eq!(dir.seed(), 1);
        assert_eq!(dir.files(), ["externalTools.json"]);
        fs::remove_file(dir.0.join("com.app.dev/externalTools.json")).unwrap();
        assert_eq!(dir.seed(), 0);
        assert!(dir.files().is_empty());
    }

    #[test]
    fn a_copy_cut_short_last_time_is_started_over() {
        let dir = Dir::new("again");
        fs::create_dir_all(dir.0.join("com.app.dev.seeding")).unwrap();
        fs::write(dir.0.join("com.app.dev.seeding/half"), "").unwrap();
        assert_eq!(dir.seed(), 1);
        assert_eq!(dir.files(), ["externalTools.json"]);
        assert!(!dir.0.join("com.app.dev.seeding").exists());
    }

    #[test]
    fn nothing_installed_leaves_no_empty_directory() {
        let dir = Dir::new("none");
        fs::remove_file(dir.0.join("com.app/externalTools.json")).unwrap();
        assert_eq!(dir.seed(), 0);
        assert!(!dir.0.join("com.app.dev").exists());
    }
}
