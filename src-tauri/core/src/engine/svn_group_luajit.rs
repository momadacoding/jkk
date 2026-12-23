//! 按组提交 L1 的精确检查：用户配置的 LuaJIT（计划 `2026-12-20-svn-group-commit-pr2.md` Task 3，spec §5.2）。
//!
//! **绝不让 LuaJIT 执行文件内容**：内容只从 stdin 进，脚本只 `loadstring` 不调用；路径不当位置参数传
//! （那样 luajit 会执行它），也不用 `-b`。`-E`：不跑用户环境里 `LUA_INIT` 的代码（独立 review 第 4 条）。
//!
//! chunk 名固定为 [`CHUNK`]（经环境变量 `JKK_CHUNK`），不是文件路径（独立 review 第 2 条）：LuaJIT 把 `=` 开头的
//! chunk 名截到 `LUA_IDSIZE - 1`（约 59 字节），长路径在报错里被截断、对不上；Windows 上 `os.getenv` 按 ANSI
//! 代码页给出非 ASCII 路径，同样对不上。路径由调用方自己记着。
//!
//! **只在用户配了路径时用**，不从 PATH 自动找（偏离 spec §6）：L1 是硬阻断，项目运行时不是 LuaJIT 而
//! PATH 上恰好有 luajit 时，`//`、`<const>` 会被它判成语法错误，按组提交被误拦。用不用只有用户知道。
//!
//! LuaJIT 自己出问题（起不来、超时、退出码不是 0 / 1、stderr 看不懂）一律返回 `Err`，调用方退回
//! tree-sitter 并写进「没有检查」，**不拦**。

use crate::engine::svn_group_syntax::{SyntaxIssue, SOURCE_LUAJIT};
use crate::engine::{perf, proc};
use crate::error::{GitError, Result};
use std::io::{Read, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// spec §5.2 的命令。开头把 stdin 改成二进制模式（只在 Windows 上）：文本模式读到 0x1A 就当文件结束，
/// 后面的错误会漏掉，合法文件反而缺 `end`。没有 ffi 或找不到 `_setmode` 时照旧用文本模式。
/// 先看 `package.preload.ffi`：没编进 ffi 的构建里，`require` 会去当前目录找 `ffi.lua` 来执行。
const SCRIPT: &str = r#"if package.preload.ffi then pcall(function() local f=require("ffi") if f.os=="Windows" then f.cdef("int _setmode(int,int);") f.C._setmode(0,0x8000) end end) end local s=io.read("*a") local f,e=loadstring(s,"="..(os.getenv("JKK_CHUNK") or "?")) if not f then io.stderr:write(e) os.exit(1) end"#;

/// 交给 LuaJIT 的 chunk 名，报错的每一行以它开头。
const CHUNK: &str = "jkk";

/// 每个文件最多等多久。正常一个文件几毫秒，等满了多半是路径指向了别的会挂住的程序。
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// 保存设置时跑 `-v` 最多等多久。
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(5);

/// 用户配置的 LuaJIT。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Luajit {
    pub path: String,
}

/// 起 `cmd`，stdin 写入 `input` 后关闭，最多等 `timeout`，到点杀掉并报错。照 `svn_cli::wait_svn_deadline`：
/// 读管道各开一个线程（不然输出写满管道缓冲区时双方互等），写 stdin 也单开线程。子进程随 jkk 一起结束。
/// 要能中途结束进程，`proc::output` 做不到，所以自己 spawn，用 `ProcTimer` 从 spawn 计到 wait（记录模式看得到它）。
fn run_deadline(
    mut cmd: Command,
    input: &[u8],
    timeout: Duration,
) -> std::io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let timer = perf::ProcTimer::start(&cmd);
    let mut child = cmd.spawn()?;
    proc::end_with_app(&child);
    let stdin = child.stdin.take();
    let bytes = input.to_vec();
    let writer = std::thread::spawn(move || {
        if let Some(mut s) = stdin {
            // 进程先退出时写会撞上断开的管道，不算错：结论看退出码与 stderr
            let _ = s.write_all(&bytes);
        }
    });
    let pipe = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = pipe(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let err = pipe(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            let e = std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("等了 {} 秒没有结束", timeout.as_secs()),
            );
            if let Some(timer) = timer {
                timer.finish(Err(&e));
            }
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if let Some(timer) = timer {
        timer.finish(Ok(&status));
    }
    let _ = writer.join();
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    Ok((status, stdout, stderr))
}

fn lj_error(msg: String) -> GitError {
    GitError::new("svn_group_luajit", msg)
}

/// 跑 `<path> -E -v`，stdout 以 `LuaJIT ` 开头才算数，返回那一行。LuaJIT 2.1 把版本行写在 stdout。
pub fn luajit_version(path: &str, timeout: Duration) -> Result<String> {
    let mut cmd = proc::hidden_command(path);
    // `-E`：不带的话 LuaJIT 打印版本之后照样执行用户环境里的 LUA_INIT（2026-12-23 实测 2.1.0-beta3）
    cmd.args(["-E", "-v"]);
    let (status, stdout, stderr) =
        run_deadline(cmd, b"", timeout).map_err(|e| lj_error(format!("运行不了 {path}：{e}")))?;
    let text = String::from_utf8_lossy(&stdout);
    let line = text.lines().next().unwrap_or("").trim().to_string();
    if status.success() && line.starts_with("LuaJIT ") {
        return Ok(line);
    }
    let said = if line.is_empty() {
        // 只取第一行：别的程序不认 `-E` 时会写出一整段用法说明
        let err = String::from_utf8_lossy(&stderr);
        err.trim().lines().next().unwrap_or("").to_string()
    } else {
        line
    };
    Err(lj_error(format!(
        "{path} 不像是 LuaJIT：`-v` 没有输出以「LuaJIT 」开头的版本行（它说：{}）",
        if said.is_empty() {
            "（什么也没说）"
        } else {
            said.as_str()
        }
    )))
}

/// 只编译不执行。`Ok(None)` = 能解析；`Ok(Some(issue))` = 语法错误；`Err` = LuaJIT 自己出了问题。
pub fn luajit_check(lj: &Luajit, chunk: &str, src: &[u8]) -> Result<Option<SyntaxIssue>> {
    luajit_check_timeout(lj, chunk, src, CHECK_TIMEOUT)
}

/// [`luajit_check`] 带可调的超时（测试用）。
pub fn luajit_check_timeout(
    lj: &Luajit,
    chunk: &str,
    src: &[u8],
    timeout: Duration,
) -> Result<Option<SyntaxIssue>> {
    let mut cmd = proc::hidden_command(&lj.path);
    cmd.args(["-E", "-e", SCRIPT]).env("JKK_CHUNK", CHUNK);
    let (status, _stdout, stderr) = run_deadline(cmd, src, timeout)
        .map_err(|e| lj_error(format!("LuaJIT（{}）没跑成：{e}", lj.path)))?;
    match status.code() {
        Some(0) => Ok(None),
        Some(1) => {
            let text = String::from_utf8_lossy(&stderr);
            parse_message(CHUNK, text.trim())
                .map(|mut i| {
                    i.path = chunk.to_string();
                    Some(i)
                })
                .ok_or_else(|| lj_error(format!("看不懂 LuaJIT 的输出：{}", text.trim())))
        }
        other => Err(lj_error(format!(
            "LuaJIT（{}）退出码是 {}，不是 0 或 1（stderr：{}）",
            lj.path,
            other.map_or_else(|| "（被信号结束）".to_string(), |c| c.to_string()),
            String::from_utf8_lossy(&stderr).trim()
        ))),
    }
}

/// `<chunk>:<行>: <消息>`。消息里有 `at line N` 时行号取它（没闭合的块的起始行），并把
/// `'end' expected (to close 'function' at line 2) near '<eof>'` 译成「第 2 行的 function 没有对应的 end」。
pub fn parse_message(chunk: &str, stderr: &str) -> Option<SyntaxIssue> {
    let first = stderr.lines().next()?;
    let rest = first.strip_prefix(chunk)?.strip_prefix(':')?;
    let (num, msg) = rest.split_once(':')?;
    let at: u32 = num.trim().parse().ok()?;
    let msg = msg.trim();
    let (line, message) = match unclosed(msg) {
        Some((want, block, line)) => (line, format!("第 {line} 行的 {block} 没有对应的 {want}")),
        None => (at, format!("第 {at} 行：{msg}")),
    };
    Some(SyntaxIssue {
        path: chunk.to_string(),
        line,
        end_line: line,
        message,
        source: SOURCE_LUAJIT.to_string(),
    })
}

/// `'X' expected (to close 'Y' at line N)` → (X, Y, N)。
fn unclosed(msg: &str) -> Option<(String, String, u32)> {
    let want = msg.strip_prefix('\'')?;
    let (want, rest) = want.split_once('\'')?;
    let rest = rest.strip_prefix(" expected (to close '")?;
    let (block, rest) = rest.split_once('\'')?;
    let rest = rest.strip_prefix(" at line ")?;
    let n: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((want.to_string(), block.to_string(), n.parse().ok()?))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn unclosed_block_takes_the_opening_line() {
        let i = parse_message(
            "main.lua",
            "main.lua:8: 'end' expected (to close 'function' at line 2) near '<eof>'",
        )
        .unwrap();
        assert_eq!((i.line, i.end_line), (2, 2));
        assert_eq!(i.message, "第 2 行的 function 没有对应的 end");
        assert_eq!(i.source, "luajit");
    }

    #[test]
    fn other_messages_keep_their_line_and_text() {
        let i = parse_message(
            "Code/中文 x.lua",
            "Code/中文 x.lua:3: unexpected symbol near '='",
        )
        .unwrap();
        assert_eq!(i.line, 3);
        assert_eq!(i.message, "第 3 行：unexpected symbol near '='");
        assert_eq!(i.path, "Code/中文 x.lua");
    }

    #[test]
    fn unreadable_output_is_none() {
        assert!(parse_message("a.lua", "").is_none());
        assert!(parse_message("a.lua", "b.lua:1: x").is_none());
        assert!(parse_message("a.lua", "a.lua:x: y").is_none());
        assert!(parse_message("a.lua", "luajit: something broke").is_none());
    }
}
