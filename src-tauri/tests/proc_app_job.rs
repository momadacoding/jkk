#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! `proc::end_with_app`：放进 Job 的子进程在父进程退出后被结束（GitHub 第 205 条）。
//!
//! 父进程必须真的退出才看得到效果，所以测试把自己（这个测试二进制）当成被测的父进程再起一次：
//! 子测试 `helper` 起一个长时间运行的 `ping`，按要求放或不放进 Job，打印 PID 后直接退出；
//! 外层测试等它退出，再看那个 `ping` 还在不在。没放进 Job 的那一组是对照：证明「父进程退出
//! 不会顺带结束子进程」这件事在本机上成立，否则放进 Job 那一组的通过说明不了什么。
#![cfg(windows)]

use app_lib::engine::proc::{end_with_app, hidden_command};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const HELPER_ENV: &str = "JKK_TEST_APP_JOB_HELPER";

/// 被外层测试当作父进程起的子进程入口，不是一条测试：平时 `#[ignore]` 不跑，外层带
/// `--ignored` 和环境变量起它（独立 review 第 7 条：不该算进通过数）。
#[test]
#[ignore = "子进程入口，由 run_helper 起"]
fn helper() {
    let Ok(mode) = std::env::var(HELPER_ENV) else {
        panic!("只该由 run_helper 带着 {HELPER_ENV} 起");
    };
    // ping 60 次约 60 秒，比整个测试长得多；是 console 程序，直接起、没有启动器
    let child = hidden_command("ping")
        .args(["-n", "60", "127.0.0.1"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    if mode == "job" {
        end_with_app(&child);
    }
    println!("PID={}", child.id());
    // 不 wait、不 kill：父进程就这样退出，留下子进程
    std::process::exit(0);
}

/// 让这个测试二进制再跑一次 `helper`，返回它起的 ping 的 PID（它返回时父进程已经退出）。
///
/// 不用 `output()`：ping 会继承 helper 的 stdout 管道句柄，`output()` 要等 ping 也结束才返回。
/// 这里读到 PID 那一行就停，只等 helper 本身退出。
fn run_helper(mode: &str) -> u32 {
    use std::io::{BufRead, BufReader};
    let mut helper = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "helper",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(HELPER_ENV, mode)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut seen = String::new();
    let mut pid = None;
    for line in BufReader::new(helper.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        // libtest 先打出 `test helper ... ` 再接 helper 的输出，PID 不在行首
        if let Some(rest) = line.split("PID=").nth(1) {
            pid = Some(rest.trim().parse().unwrap());
            break;
        }
        seen.push_str(&line);
        seen.push('\n');
    }
    let status = helper.wait().unwrap();
    assert!(status.success(), "helper 退出码 {status}：{seen}");
    pid.unwrap_or_else(|| panic!("helper 没打印 PID：{seen}"))
}

fn alive(pid: u32) -> bool {
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

/// 最多等 `within`，看 `pid` 会不会退出。
fn exits_within(pid: u32, within: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < within {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !alive(pid)
}

#[test]
fn a_child_in_the_job_ends_when_the_parent_exits() {
    let pid = run_helper("job");
    assert!(
        exits_within(pid, Duration::from_secs(5)),
        "放进 Job 的 ping（PID {pid}）在父进程退出 5 秒后还在"
    );
}

#[test]
fn a_child_outside_the_job_outlives_the_parent() {
    // 对照组：不放进 Job 时子进程留下来，正是第 205 条看到的形态
    let pid = run_helper("plain");
    let survived = !exits_within(pid, Duration::from_secs(2));
    // 收掉留下的 ping，不管断言结果
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .output();
    assert!(
        survived,
        "没放进 Job 的 ping（PID {pid}）跟着父进程退出了，对照不成立"
    );
}
