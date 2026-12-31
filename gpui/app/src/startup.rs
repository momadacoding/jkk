//! 启动参数、标题里的版本、性能记录。

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use jkk_core::engine::perf;
use jkk_view::desktop::title::{checkout_name, version_title};

#[derive(Debug, Default, PartialEq)]
pub struct Args {
    pub repo: Option<PathBuf>,
    pub perf: bool,
    /// 除了 `--perf` 还有几个，写进性能记录
    pub others: usize,
}

/// `args` 含 argv[0]。
pub fn parse(args: &[OsString]) -> Args {
    let rest: Vec<_> = args.iter().skip(1).filter(|a| *a != perf::FLAG).collect();
    let repo = rest.iter().find(|a| !a.to_string_lossy().starts_with("--"));
    Args {
        // 相对路径存进会话的话，下次从别的目录启动，打开的就是另一个仓库
        repo: repo.map(|p| std::path::absolute(p).unwrap_or_else(|_| PathBuf::from(p))),
        perf: perf::flag_in(args),
        others: rest.len(),
    }
}

/// 这份构建的名字和版本。
pub fn title() -> String {
    let dev = cfg!(debug_assertions);
    let checkout = dev
        .then(|| checkout_name(env!("CARGO_MANIFEST_DIR")))
        .flatten();
    let describe = option_env!("JKK_GIT_DESCRIBE");
    let mut title = version_title(env!("JKK_VERSION"), describe, dev, checkout);
    if perf::enabled() {
        title.push_str(" [perf]");
    }
    title
}

/// 带 `--perf` 启动：耗时写进 `logs/perf/` 里的一个新文件。
pub fn open_perf(logs: &Path, others: usize) -> std::io::Result<()> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let name = perf::file_name(secs, std::process::id());
    perf::install(perf::PerfLog::create(logs.join("perf").join(name))?);
    let dev = cfg!(debug_assertions);
    perf::record(&perf::meta_record(others, dev, env!("JKK_VERSION")));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{parse, Args};
    use std::ffi::OsString;

    #[test]
    fn the_repo_is_the_first_argument_that_is_not_a_flag() {
        let args = |list: &[&str]| {
            let list: Vec<_> = list.iter().map(OsString::from).collect();
            parse(&list)
        };
        assert_eq!(args(&["jkk"]), Args::default());
        let here = std::env::current_dir().unwrap_or_default();
        for list in [&["jkk", "--perf", "a"], &["jkk", "a", "--perf"]] {
            let got = args(list);
            assert_eq!(got.repo, Some(here.join("a")));
            assert!(got.perf);
            assert_eq!(got.others, 1);
        }
        assert_eq!(args(&["jkk", "--what"]).repo, None);
    }
}
