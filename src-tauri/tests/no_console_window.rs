#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 守住「不许有第二个 spawn 入口」这条约束。
//!
//! release 构建带 `windows_subsystem = "windows"`（`src/main.rs`），GUI 进程本身
//! 没有 console。Windows 的 CreateProcess 在这种父进程下启动 console 子进程时，
//! 会**新分配一个 console 窗口**——git.exe 正是 console 程序，于是 pull、删分支、
//! commit 等每个操作都闪一下黑框。debug 构建是 console 子系统、有 console 可继承，
//! 所以 `pnpm tauri dev` 里完全看不到这个缺陷，只有装机版才暴露。
//!
//! 解法是 `CREATE_NO_WINDOW`，统一封在 `engine::proc::hidden_command` 里。
//! 这个测试保证今后新增的子进程调用不会绕开它——漏掉不会编译失败、不会被
//! clippy 抓到，只会在装机版上重新开始闪。

use std::fs;
use std::path::{Path, PathBuf};

/// 唯一允许出现裸 `Command::new` 的地方：helper 自己。
const ALLOWED: &str = "proc.rs";

/// 应用（`src/`）与引擎（`core/src/`，jkk-core）的全部源文件。两处都要扫：
/// `proc.rs` 和绝大多数子进程调用在引擎里，只扫 `src/` 会让两个断言里的「扫到 helper」那条直接失败。
fn source_files() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in [root.join("src"), root.join("core").join("src")] {
        assert!(dir.is_dir(), "找不到源码目录: {}", dir.display());
        collect_rs(&dir, &mut files);
    }
    files
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("读取源码目录失败") {
        let path = entry.expect("读取目录项失败").path();
        if path.is_dir() {
            collect_rs(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn every_subprocess_goes_through_hidden_command() {
    let files = source_files();
    assert!(!files.is_empty(), "一个源文件都没扫到，测试本身失效了");

    let mut offenders = Vec::new();
    let mut allowed_hits = 0usize;

    for path in &files {
        let text = fs::read_to_string(path).expect("读取源文件失败");
        let name = path.file_name().unwrap().to_string_lossy().to_string();

        for (i, line) in text.lines().enumerate() {
            // `#[cfg(test)]` 之后是单测模块，跑在 console 子系统的测试进程里，
            // 不受这条约束管；本仓库的测试模块一律放在文件末尾。
            if line.trim_start().starts_with("#[cfg(test)]") {
                break;
            }
            // 注释里提 Command::new 是在解释这段历史，不是调用
            if line.trim_start().starts_with("//") {
                continue;
            }
            if !line.contains("Command::new(") {
                continue;
            }
            if name == ALLOWED {
                allowed_hits += 1;
                continue;
            }
            offenders.push(format!("{}:{}: {}", name, i + 1, line.trim()));
        }
    }

    assert!(
        offenders.is_empty(),
        "以下位置直接构造了 Command，装机版上每次调用都会闪出一个 console 黑框：\n  {}\n\
         改用 engine::proc::hidden_command（git 命令则走 engine::git_cli::run_git）。",
        offenders.join("\n  ")
    );
    assert!(
        allowed_hits > 0,
        "在 {ALLOWED} 里没扫到 Command::new，helper 可能被改名或挪走了，\
         这个测试已经失去意义，请同步更新 ALLOWED。"
    );
}

/// 自己 `spawn()` 的地方及各自允许的次数：`git_cli` 的 stdin 管道（`pipe_through`）与逐行交互的
/// `GitLineSession`（重放的 `merge-tree --stdin`，计划 2026-11-30）各一处，都用 `ProcTimer` 从 spawn
/// 计到 wait；两个外部程序启动器
/// 只记 `mark`，`svn_cli` 的带超时查询（`run_svn_deadline_bytes`，要能中途结束进程，`output()`
/// 做不到）同样用 `ProcTimer` 手工计时。按次数而不是按文件放行：同一文件里再加一个 `spawn()`
/// 也要过这里（review 第 7 条）。`proc.rs` 的 `output_ending_with_app`（第 205 条：先 spawn 拿到
/// 句柄才能放进 Job）同样用 `ProcTimer` 从 spawn 计到 wait；`output_watched`（远程命令的无输出超时与
/// 停止，要能中途结束整棵进程树）也是。`svn_group_luajit.rs` 的 `run_deadline`（按组提交 L1 用 LuaJIT 查语法，
/// 每个文件 10 秒超时，同样要能中途结束进程）也用 `ProcTimer` 从 spawn 计到 wait。
///
/// 已知盲区：`Command::status()` 不在扫描范围内——libgit2 的 `delta.status()` 同名，按行匹配会误报。
/// 目前 src 里非测试代码没有 `Command::status()`。
const SPAWN_ALLOWED: [(&str, usize); 6] = [
    ("git_cli.rs", 2),
    ("launcher.rs", 1),
    ("external_launch.rs", 1),
    ("svn_cli.rs", 1),
    ("proc.rs", 2),
    ("svn_group_luajit.rs", 1),
];

/// 记录模式（`--perf`）要看到每个子进程：`output()` 一律走 `engine::proc::output`，
/// 漏一个不会报错，只会让记录里少一类进程、时间线对不上（设计 §4.3）。
#[test]
fn every_output_goes_through_the_timed_wrapper() {
    let files = source_files();

    let mut offenders = Vec::new();
    let mut wrapped = 0usize;
    for path in &files {
        let text = fs::read_to_string(path).expect("读取源文件失败");
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let spawn_budget = SPAWN_ALLOWED
            .iter()
            .find(|(f, _)| *f == name)
            .map_or(0, |(_, n)| *n);
        let mut spawns = Vec::new();
        for (i, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("#[cfg(test)]") {
                break;
            }
            if line.trim_start().starts_with("//") {
                continue;
            }
            if line.contains("proc::output(") {
                wrapped += 1;
            }
            let here = format!("{}:{}: {}", name, i + 1, line.trim());
            if line.contains(".output()") && name != ALLOWED {
                offenders.push(here.clone());
            }
            if line.contains(".spawn()") {
                spawns.push(here);
            }
        }
        if spawns.len() > spawn_budget {
            offenders.extend(spawns);
        }
    }
    assert!(
        offenders.is_empty(),
        "以下位置直接起了子进程，记录模式看不到它们：\n  {}\n改用 engine::proc::output。",
        offenders.join("\n  ")
    );
    assert!(
        wrapped > 5,
        "只扫到 {wrapped} 处 proc::output，扫描本身可能失效了"
    );
}
