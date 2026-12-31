//! 日志写进文件，release 版也常开：出了事要查得到当时拦下了什么。位置与正式版相同，文件名不同，
//! 两版同时开着时不会写到一起。

use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use log::{Level, LevelFilter, Log, Metadata, Record};

/// 单个文件的上限，满了换新的。
const FILE_BYTES: u64 = 2 * 1024 * 1024;
/// 换下来的旧文件留几份。
const KEPT: usize = 5;
const NAME: &str = "jkk-gpui";

struct FileLog {
    dir: PathBuf,
    limit: u64,
    /// 打不开时为 None，下一条再试
    out: Mutex<Option<(File, u64)>>,
}

impl FileLog {
    fn new(dir: PathBuf, limit: u64) -> Self {
        FileLog {
            dir,
            limit,
            out: Mutex::new(None),
        }
    }

    fn open(&self) -> std::io::Result<(File, u64)> {
        fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{NAME}.log"));
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let len = file.metadata()?.len();
        Ok((file, len))
    }

    /// 写不进去就算了：日志出问题不能拖垮应用。
    fn line(&self, text: &str) {
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        if out.as_ref().is_some_and(|(_, len)| *len >= self.limit) {
            // 先关掉再改名，Windows 上开着的文件改不了名
            *out = None;
            let _ = rotate(&self.dir);
        }
        if out.is_none() {
            *out = self.open().ok();
        }
        if let Some((file, len)) = out.as_mut() {
            if writeln!(file, "{text}").is_err() {
                *out = None;
            } else {
                *len += text.len() as u64 + 1;
            }
        }
    }
}

/// `jkk-gpui.log` 改名成 `jkk-gpui.1.log`，原来的 1 变 2，最老的删掉。
fn rotate(dir: &Path) -> std::io::Result<()> {
    let old = |n: usize| dir.join(format!("{NAME}.{n}.log"));
    // 先挪开当前这份：被别的程序占着挪不动时，下面不能白白删掉最老的
    fs::rename(dir.join(format!("{NAME}.log")), old(0))?;
    let _ = fs::remove_file(old(KEPT));
    for n in (0..KEPT).rev() {
        if old(n).exists() {
            fs::rename(old(n), old(n + 1))?;
        }
    }
    Ok(())
}

impl Log for FileLog {
    /// 界面库每帧都可能说话，只收它的警告。
    fn enabled(&self, metadata: &Metadata) -> bool {
        let ours = metadata.target().starts_with("jkk");
        metadata.level() <= if ours { Level::Info } else { Level::Warn }
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            let now = jiff::Timestamp::now()
                .to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d][%H:%M:%S");
            let (target, level) = (record.target(), record.level());
            self.line(&format!("[{now}][{target}][{level}] {}", record.args()));
        }
    }

    fn flush(&self) {}
}

pub fn install(dir: &Path) {
    let logger = FileLog::new(dir.to_path_buf(), FILE_BYTES);
    if log::set_boxed_logger(Box::new(logger)).is_err() {
        return;
    }
    log::set_max_level(LevelFilter::Info);
    // release 版没有控制台，崩溃的原因只有这里留得下
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!(target: "jkk", "崩溃：{info}");
        before(info);
    }));
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
mod tests {
    use super::{FileLog, Level, KEPT};
    use log::{Log as _, Metadata};

    #[test]
    fn a_full_file_is_rotated_and_only_a_few_are_kept() {
        let dir = std::env::temp_dir().join(format!("jkk-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // 每条都超过上限：一条一个文件
        let log = FileLog::new(dir.join("logs"), 4);
        for n in 0..KEPT + 3 {
            log.line(&format!("line {n}"));
        }
        let read = |name: &str| std::fs::read_to_string(dir.join("logs").join(name)).unwrap();
        assert_eq!(read("jkk-gpui.log"), format!("line {}\n", KEPT + 2));
        assert_eq!(read("jkk-gpui.1.log"), format!("line {}\n", KEPT + 1));
        assert_eq!(read(&format!("jkk-gpui.{KEPT}.log")), "line 2\n");
        let count = std::fs::read_dir(dir.join("logs")).unwrap().count();
        assert_eq!(count, KEPT + 1);
        // 重新打开时接着写，不清掉原来的
        drop(log);
        let log = FileLog::new(dir.join("logs"), 1000);
        log.line("again");
        assert_eq!(read("jkk-gpui.log"), format!("line {}\nagain\n", KEPT + 2));
        // 开着的文件在 Windows 上删不掉
        drop(log);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_files_stay_when_the_current_one_cannot_be_moved() {
        let dir = std::env::temp_dir().join(format!("jkk-log-stuck-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // 挪过去的地方被一个目录占着，代替「文件被别的程序占着」
        std::fs::create_dir_all(dir.join("jkk-gpui.0.log/x")).unwrap();
        let oldest = dir.join(format!("jkk-gpui.{KEPT}.log"));
        std::fs::write(&oldest, "old").unwrap();
        let log = FileLog::new(dir.clone(), 4);
        for n in 0..KEPT + 3 {
            log.line(&format!("line {n}"));
        }
        assert_eq!(std::fs::read_to_string(&oldest).unwrap(), "old");
        let now = std::fs::read_to_string(dir.join("jkk-gpui.log")).unwrap();
        assert_eq!(now.lines().count(), KEPT + 3);
        drop(log);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_warnings_of_other_crates_are_kept() {
        let log = FileLog::new(std::env::temp_dir(), 1);
        let kept = |target: &str, level| {
            log.enabled(&Metadata::builder().target(target).level(level).build())
        };
        assert!(kept("jkk_core::engine::svn_follow", Level::Info));
        assert!(!kept("jkk_core::engine::svn_follow", Level::Debug));
        assert!(kept("gpui::window", Level::Warn));
        assert!(!kept("gpui::window", Level::Info));
    }
}
