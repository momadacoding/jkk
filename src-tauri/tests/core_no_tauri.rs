#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 守住 AGENTS.md §7.3：jkk-core（`src-tauri/core/`）不得依赖 Tauri。
//!
//! jkk-core 是 Tauri 应用和以后 GPUI 前端共用的引擎（GPUI 迁移设计阶段 0）。
//! 有人往 `core/Cargo.toml` 里加 `tauri` / `tauri-plugin-*`，或者加了一个间接拉进 Tauri 的
//! crate，编译、clippy 都不会报错——要等 GPUI 前端编不过、或者被迫跟着带上整套 WebView 才发现。
//!
//! 用 `cargo tree` 看**传递**依赖，而不是只读 `core/Cargo.toml` 的文本：间接依赖同样算。
//! `--all-features`：写成 `optional = true`、再由应用打开 feature 拉进来的 Tauri 同样拦住。
//!
//! 已知盲区：`cargo tree` 只看本机平台（Windows），写在 `[target.'cfg(unix)'.dependencies]` 下的
//! Tauri 看不到。`--target all` 本机离线能跑，但没在干净的 CI runner 上核实过，暂不加。

use std::path::Path;
use std::process::Command;

/// 出现任何一个都说明 Tauri 进了依赖树：tauri 本体与插件、它的窗口层 tao、WebView 层 wry。
fn is_tauri_stack(name: &str) -> bool {
    name.starts_with("tauri") || name == "tao" || name == "wry" || name.starts_with("webview2-com")
}

/// `cargo tree -p <pkg>` 列出的全部包名（去重前），只看 normal 与 build 依赖：
/// dev 依赖不进以后 GPUI 前端的二进制，不在这条约束内。
fn dependency_names(package: &str) -> Vec<String> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let out = Command::new(env!("CARGO"))
        .args([
            "tree",
            "-p",
            package,
            "-e",
            "normal,build",
            "--prefix",
            "none",
            "--all-features",
            "--offline",
            "--locked",
        ])
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .expect("启动 cargo tree 失败");
    assert!(
        out.status.success(),
        "cargo tree -p {package} 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_string)
        .collect()
}

#[test]
fn jkk_core_does_not_depend_on_tauri() {
    let names = dependency_names("jkk-core");
    // 自检：真的列出了 jkk-core 的依赖树，而不是一份空表让下面的断言白白通过
    assert!(
        names.iter().any(|n| n == "jkk-core") && names.iter().any(|n| n == "git2"),
        "cargo tree 的输出里没有 jkk-core / git2，解析可能失效了：{names:?}"
    );
    let mut tauri: Vec<&String> = names.iter().filter(|n| is_tauri_stack(n)).collect();
    tauri.sort();
    tauri.dedup();
    assert!(
        tauri.is_empty(),
        "jkk-core 的依赖树里出现了 Tauri：{tauri:?}\n\
         引擎要给 Tauri 应用和 GPUI 前端共用，只服务 Tauri 的代码放在 src-tauri/src/（AGENTS.md §7.3）。\n\
         用 `cargo tree -p jkk-core -i <上面的包名>` 查是谁拉进来的。"
    );
}

#[test]
fn the_check_does_see_tauri_where_it_is() {
    // 反例：同一套解析在 app 上必须认出 Tauri，证明上面那条不是因为认不出才通过
    let names = dependency_names("app");
    assert!(
        names.iter().any(|n| n == "tauri"),
        "app 的依赖树里没认出 tauri"
    );
    assert!(names.iter().any(|n| is_tauri_stack(n) && n != "tauri"));
}
