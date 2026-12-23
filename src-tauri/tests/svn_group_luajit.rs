#![allow(clippy::unwrap_used, clippy::panic, clippy::print_stderr)] // 测试里 unwrap / panic 即断言；跳过时打印原因
//! 按组提交 L1 的 LuaJIT 与按仓库的路径设置（计划 `2026-12-20-svn-group-commit-pr2.md` Task 3）。
//! 用真 LuaJIT 的几条在找不到 `luajit` 时跳过；假可执行文件用 shell 脚本，只在 Unix 上跑。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::svn_config::{config_path, read_config, set_luajit};
use app_lib::engine::svn_group_luajit::{
    luajit_check, luajit_check_timeout, luajit_version, Luajit,
};
use app_lib::engine::svn_group_syntax::{check_contents, SyntaxTool};
#[cfg(unix)]
use std::process::Command;
use std::time::Duration;
use svn_fixtures::{hybrid_with_colleague, luajit_in, luajit_on_path};
use tempfile::TempDir;

fn real_luajit() -> Option<String> {
    let p = luajit_on_path();
    if p.is_none() {
        eprintln!("跳过：PATH 上没有 luajit");
    }
    p
}

/// 找到的路径要能直接交给 `set_luajit`：本机形式的绝对路径。原先用 `sh -c "command -v luajit"`，
/// Windows 上给的是 `/c/...`，起不来也不算绝对路径，装了 LuaJIT 反而会红。
#[test]
fn the_lookup_gives_a_native_absolute_path() {
    let d = TempDir::new().unwrap();
    let (empty, bin) = (d.path().join("empty"), d.path().join("bin 目录"));
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let exe = bin.join(format!("luajit{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&exe, "").unwrap();
    let path = std::env::join_paths([&empty, &bin]).unwrap();
    let found = luajit_in(&path).unwrap();
    assert_eq!(std::path::Path::new(&found), exe);
    assert!(std::path::Path::new(&found).is_absolute());
    assert_eq!(luajit_in(empty.as_os_str()), None);
}

#[cfg(unix)]
fn fake(dir: &std::path::Path, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.to_str().unwrap().to_string()
}

const MISSING_END: &[u8] =
    b"local M = {}\nfunction M.a()\n  if x then\n    y()\n  end\n\nreturn M\n";
const GOOD: &[u8] = b"local M = {}\nreturn M\n";

#[test]
fn check_reports_the_function_line_and_passes_good_files() {
    let Some(p) = real_luajit() else { return };
    let lj = Luajit { path: p };
    let i = luajit_check(&lj, "main.lua", MISSING_END).unwrap().unwrap();
    assert_eq!(i.line, 2);
    assert_eq!(i.message, "第 2 行的 function 没有对应的 end");
    assert_eq!(i.source, "luajit");
    assert!(luajit_check(&lj, "main.lua", GOOD).unwrap().is_none());
}

#[test]
fn a_long_path_keeps_its_issue() {
    // LuaJIT 把 chunk 名截到约 59 字节：路径不能当 chunk 名（独立 review 第 2 条）
    let Some(p) = real_luajit() else { return };
    let lj = Luajit { path: p };
    let path = format!(
        "Code/{}/中文目录/Main.lua",
        "VeryLongDirectoryName/".repeat(5)
    );
    let i = luajit_check(&lj, &path, MISSING_END).unwrap().unwrap();
    assert_eq!(i.path, path);
    assert_eq!(i.line, 2);
    assert_eq!(i.message, "第 2 行的 function 没有对应的 end");
}

#[test]
fn lua_init_is_not_run() {
    // `-E`：用户环境里的 LUA_INIT 不执行（独立 review 第 4 条），保存设置时的 `-v` 也一样：LuaJIT 打印版本之后
    // 照样跑 LUA_INIT（2026-12-23 实测 2.1.0-beta3）。只在这个测试里设，别的测试也带 -E，不受影响
    let Some(p) = real_luajit() else { return };
    let d = TempDir::new().unwrap();
    let marker = d.path().join("init-ran");
    std::env::set_var(
        "LUA_INIT",
        format!(
            "io.open({:?},'w'):write('x') io.stderr:write('banner\\n')",
            marker.to_str().unwrap()
        ),
    );
    let lj = Luajit { path: p };
    let i = luajit_check(&lj, "main.lua", MISSING_END);
    let ran_by_check = marker.exists();
    let v = luajit_version(&lj.path, Duration::from_secs(5));
    std::env::remove_var("LUA_INIT");
    assert_eq!(i.unwrap().unwrap().line, 2);
    assert!(!ran_by_check, "检查语法时执行了 LUA_INIT");
    assert!(v.unwrap().starts_with("LuaJIT "));
    assert!(!marker.exists(), "查版本时执行了 LUA_INIT");
}

#[test]
fn check_never_runs_the_content() {
    let Some(p) = real_luajit() else { return };
    let d = TempDir::new().unwrap();
    let lj = Luajit { path: p };
    // 检查时的工作目录是 jkk 的，不是这个临时目录：写文件的代码就算执行了也写到 cwd。两处都看
    let cwd_before: Vec<_> = std::fs::read_dir(".")
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    let src = format!(
        "os.exit(7)\nio.open({:?},\"w\"):write(\"x\")\nio.open(\"pwned-by-test\",\"w\"):write(\"x\")\n",
        d.path().join("pwned").to_str().unwrap()
    );
    assert!(luajit_check(&lj, "a.lua", src.as_bytes())
        .unwrap()
        .is_none());
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    let cwd_after: Vec<_> = std::fs::read_dir(".")
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(cwd_before.len(), cwd_after.len());
}

#[cfg(unix)]
#[test]
fn odd_exit_codes_hangs_and_unreadable_output_are_errors() {
    let d = TempDir::new().unwrap();
    let three = Luajit {
        path: fake(d.path(), "three", "exit 3"),
    };
    assert!(luajit_check(&three, "a.lua", GOOD).is_err());
    let gibberish = Luajit {
        path: fake(d.path(), "gib", "cat >/dev/null; echo 'boom' >&2; exit 1"),
    };
    assert!(luajit_check(&gibberish, "a.lua", GOOD).is_err());
    let hang = Luajit {
        path: fake(d.path(), "hang", "sleep 30"),
    };
    let t = std::time::Instant::now();
    let e = luajit_check_timeout(&hang, "a.lua", GOOD, Duration::from_millis(300)).unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    assert!(e.message.contains("没跑成"), "{}", e.message);
    let missing = Luajit {
        path: d.path().join("nope").to_str().unwrap().to_string(),
    };
    assert!(luajit_check(&missing, "a.lua", GOOD).is_err());
}

#[cfg(unix)]
#[test]
fn a_failing_luajit_falls_back_to_tree_sitter_and_says_so() {
    let d = TempDir::new().unwrap();
    let three = Luajit {
        path: fake(d.path(), "three", "exit 3"),
    };
    let f = vec![("main.lua".to_string(), MISSING_END.to_vec())];
    let r = check_contents(
        &f,
        |_| Ok([Some(GOOD.to_vec()), Some(GOOD.to_vec())]),
        Some(&three),
    )
    .unwrap();
    assert_eq!(r.issues.len(), 1);
    assert_eq!(r.issues[0].source, "treeSitter");
    assert_eq!(r.tool, SyntaxTool::TreeSitter);
    assert_eq!(r.unchecked.len(), 1);
    assert_eq!(r.unchecked[0].layer, "syntax");
    assert!(
        r.unchecked[0].reason.contains("LuaJIT 没用上"),
        "{}",
        r.unchecked[0].reason
    );
}

/// 上面几条靠 shell 脚本，只在 Unix 上跑；这里不用脚本，Windows 也覆盖得到。冒充 LuaJIT 的是这个测试程序自己：
/// 它不认 `-E`，退出码 101。另一种是配好之后程序被删了。都要退回 tree-sitter、照样拦住，并写明原因。
#[test]
fn a_broken_or_missing_luajit_falls_back_on_every_platform() {
    let d = TempDir::new().unwrap();
    let not_luajit = std::env::current_exe().unwrap();
    let gone = d
        .path()
        .join(format!("luajit{}", std::env::consts::EXE_SUFFIX));
    for (path, why) in [(not_luajit, "退出码是 101"), (gone, "没跑成")] {
        let lj = Luajit {
            path: path.to_str().unwrap().to_string(),
        };
        let f = vec![
            ("main.lua".to_string(), MISSING_END.to_vec()),
            ("other.lua".to_string(), GOOD.to_vec()),
        ];
        let r = check_contents(
            &f,
            |_| Ok([Some(GOOD.to_vec()), Some(GOOD.to_vec())]),
            Some(&lj),
        )
        .unwrap();
        assert_eq!(r.tool, SyntaxTool::TreeSitter, "{why}");
        assert_eq!(r.issues.len(), 1, "{why}");
        assert_eq!(r.issues[0].path, "main.lua");
        assert_eq!(r.issues[0].line, 2);
        assert_eq!(r.issues[0].source, "treeSitter");
        // 两个文件只写一条：第一次失败之后不再试
        assert_eq!(r.unchecked.len(), 1, "{why}");
        assert_eq!(r.unchecked[0].layer, "syntax");
        let reason = &r.unchecked[0].reason;
        assert!(reason.contains("LuaJIT 没用上"), "{reason}");
        assert!(reason.contains(why), "{reason}");
    }
}

/// 一个查得出 `//`、随时可以删掉的 LuaJIT：有真的就拷一份（Windows 上连 `lua51.dll`），没有时 Unix 上用脚本冒充。
fn removable_luajit(dir: &std::path::Path) -> Option<String> {
    if let Some(real) = luajit_on_path() {
        let real = std::path::PathBuf::from(real);
        let to = dir.join(real.file_name().unwrap());
        std::fs::copy(&real, &to).unwrap();
        let dll = real.with_file_name("lua51.dll");
        if dll.is_file() {
            std::fs::copy(&dll, dir.join("lua51.dll")).unwrap();
        }
        return Some(to.to_str().unwrap().to_string());
    }
    #[cfg(unix)]
    return Some(fake(
        dir,
        "lj",
        "cat >/dev/null; echo \"jkk:1: unexpected symbol near '/'\" >&2; exit 1",
    ));
    #[cfg(not(unix))]
    {
        eprintln!("跳过：PATH 上没有 luajit");
        None
    }
}

/// LuaJIT 判完 T 才坏：T 与 HEAD / BASE 必须用同一把尺子。三个版本都有 `//`（原本就有，不是拆分造成的），
/// 留着 LuaJIT 对 T 的结论、旧版本却由放行 `//` 的 tree-sitter 判，就会误拦。
#[test]
fn luajit_breaking_after_the_target_does_not_mix_judges() {
    const DIV: &[u8] = b"local x = 7 // 2\n";
    let d = TempDir::new().unwrap();
    let Some(path) = removable_luajit(d.path()) else {
        return;
    };
    let lj = Luajit { path: path.clone() };
    let f = vec![("a.lua".to_string(), DIV.to_vec())];
    let mut asked = 0;
    let r = check_contents(
        &f,
        |_| {
            // 走到这里说明 LuaJIT 判 T 有错；读旧版本时它没了
            asked += 1;
            std::fs::remove_file(&path).unwrap();
            Ok([Some(DIV.to_vec()), Some(DIV.to_vec())])
        },
        Some(&lj),
    )
    .unwrap();
    assert_eq!(asked, 1);
    assert!(r.issues.is_empty(), "{:?}", r.issues);
    assert_eq!(r.tool, SyntaxTool::TreeSitter);
    assert_eq!(r.unchecked.len(), 1);
}

/// Windows 的 stdin 默认是文本模式，读到 0x1A 就当文件结束：后面的错误漏掉，合法文件反而缺 `end`。
#[test]
fn a_ctrl_z_byte_does_not_cut_the_file_short() {
    let Some(p) = real_luajit() else { return };
    let lj = Luajit { path: p };
    let good = b"local function f()\r\n  -- \x1a\r\n  return 1\r\nend\r\nreturn f\r\n";
    assert_eq!(luajit_check(&lj, "a.lua", good).unwrap(), None);
    let bad = b"-- \x1a\r\nlocal x = = 1\r\n";
    assert_eq!(luajit_check(&lj, "a.lua", bad).unwrap().unwrap().line, 2);
}

/// 到点就杀掉并报错。期限给 0：进程刚起来、不可能已经跑完，走的就是超时那条路。
#[test]
fn a_check_past_its_deadline_is_killed_on_every_platform() {
    let lj = Luajit {
        path: std::env::current_exe()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string(),
    };
    let e = luajit_check_timeout(&lj, "a.lua", GOOD, Duration::ZERO).unwrap_err();
    assert!(e.message.contains("没有结束"), "{}", e.message);
}

#[test]
fn a_working_luajit_is_the_judge_for_lua() {
    let Some(p) = real_luajit() else { return };
    let lj = Luajit { path: p };
    // tree-sitter 放行 `//`，LuaJIT 不放行：配了 LuaJIT 时以它为准
    let f = vec![("a.lua".to_string(), b"local x = 7 // 2\n".to_vec())];
    let r = check_contents(
        &f,
        |_| Ok([Some(GOOD.to_vec()), Some(GOOD.to_vec())]),
        Some(&lj),
    )
    .unwrap();
    assert_eq!(r.tool, SyntaxTool::LuaJit);
    assert_eq!(r.issues.len(), 1);
    assert_eq!(r.issues[0].source, "luajit");
    // 没配：只用 tree-sitter，漏报（spec 接受）
    let r = check_contents(&f, |_| panic!(), None).unwrap();
    assert!(r.issues.is_empty());
    assert_eq!(r.tool, SyntaxTool::TreeSitter);
}

#[test]
fn version_line_comes_from_stdout() {
    let Some(p) = real_luajit() else { return };
    let v = luajit_version(&p, Duration::from_secs(5)).unwrap();
    assert!(v.starts_with("LuaJIT "), "{v}");
}

// —— 按仓库的设置 ——

fn raw_config(repo: &str) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(config_path(repo)).unwrap()).unwrap()
}

#[test]
fn set_luajit_saves_a_valid_path_and_clears_with_empty() {
    let Some(p) = real_luajit() else { return };
    let fx = hybrid_with_colleague();
    let repo = fx.wc_str();
    let before = raw_config(&repo);
    let v = set_luajit(&repo, &format!("  {p}  ")).unwrap().unwrap();
    assert!(v.starts_with("LuaJIT "));
    assert_eq!(
        read_config(&repo).unwrap().luajit.as_deref(),
        Some(p.as_str())
    );
    // 原有的键原样留着
    let after = raw_config(&repo);
    for (k, v) in before.as_object().unwrap() {
        assert_eq!(&after[k], v, "{k}");
    }
    assert_eq!(set_luajit(&repo, "   ").unwrap(), None);
    assert!(read_config(&repo).unwrap().luajit.is_none());
    assert!(raw_config(&repo).get("luajit").is_none());
}

#[cfg(unix)]
#[test]
fn set_luajit_refuses_things_that_are_not_luajit_and_keeps_the_config() {
    let fx = hybrid_with_colleague();
    let repo = fx.wc_str();
    let before = std::fs::read_to_string(config_path(&repo)).unwrap();
    let d = TempDir::new().unwrap();
    let git = String::from_utf8_lossy(
        &Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();
    for bad in [
        // 裸名字与相对路径：不去 PATH 上找，也不按启动目录解析（独立 review 第 7 条）
        "luajit".to_string(),
        "tools/luajit".to_string(),
        git,
        d.path().join("nope").to_str().unwrap().to_string(),
        fake(d.path(), "hang", "sleep 30"),
        fake(d.path(), "liar", "echo 'Lua 5.4.6'"),
    ] {
        let t = std::time::Instant::now();
        assert!(set_luajit(&repo, &bad).is_err(), "{bad}");
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "{bad}: {:?}",
            t.elapsed()
        );
        assert_eq!(
            std::fs::read_to_string(config_path(&repo)).unwrap(),
            before,
            "{bad}"
        );
    }
}

/// 不认 `-E` 的程序（git）会往 stderr 写一整段用法说明：错误里只带第一行。
#[test]
fn the_refusal_quotes_only_the_first_line() {
    let git = if cfg!(windows) { "git.exe" } else { "git" };
    let e = luajit_version(git, Duration::from_secs(5)).unwrap_err();
    assert!(e.message.contains("不像是 LuaJIT"), "{}", e.message);
    assert!(e.message.contains("unknown option"), "{}", e.message);
    assert_eq!(e.message.lines().count(), 1, "{}", e.message);
}

#[test]
fn old_configs_without_the_key_read_as_none() {
    let fx = hybrid_with_colleague();
    assert!(read_config(&fx.wc_str()).unwrap().luajit.is_none());
}
