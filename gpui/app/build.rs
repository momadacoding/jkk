//! 版本号、git 提交、exe 图标。

#[path = "../../src-tauri/build_support/git_describe.rs"]
mod git_describe;

use std::path::{Path, PathBuf};

// 构建脚本里失败就是构建失败，和 src-tauri/build.rs 一致
#[allow(clippy::panic, clippy::unwrap_used, clippy::print_stdout)]
fn main() {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());

    // 发版时只改正式版那份版本号，这里跟着它走
    let manifest = dir.join("../../src-tauri/Cargo.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let version = text
        .lines()
        .find_map(|l| l.strip_prefix("version = \"")?.strip_suffix('"'))
        .unwrap_or_else(|| panic!("{} 里没有版本号", manifest.display()));
    println!("cargo:rustc-env=JKK_VERSION={version}");
    println!("cargo:rerun-if-changed={}", manifest.display());

    match git_describe::git_describe(&dir) {
        Some(d) => println!("cargo:rustc-env=JKK_GIT_DESCRIBE={d}"),
        // 发版的包标题不对，宁可编不出来
        None if std::env::var_os("JKK_REQUIRE_GIT_DESCRIBE").is_some() => {
            panic!("设置了 JKK_REQUIRE_GIT_DESCRIBE，但 git describe 失败")
        }
        None => {}
    }
    println!("cargo:rerun-if-env-changed=JKK_REQUIRE_GIT_DESCRIBE");
    for p in git_describe::watch_paths(&dir) {
        println!("cargo:rerun-if-changed={}", p.display());
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        resources(&dir.join("../../src-tauri/icons/icon.ico"), version);
    }
}

/// 图标的编号必须是 1：GPUI 按这个编号给窗口找图标。
#[allow(clippy::unwrap_used, clippy::print_stdout)]
fn resources(icon: &Path, version: &str) {
    println!("cargo:rerun-if-changed={}", icon.display());
    let numbers: Vec<&str> = version.split(['.', '-']).take(3).collect();
    let quad = format!("{},0", numbers.join(","));
    let icon = icon.display().to_string().replace('\\', "/");
    let rc = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {quad}
PRODUCTVERSION {quad}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "jkk"
      VALUE "FileVersion", "{version}"
      VALUE "ProductName", "jkk"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let path = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("jkk.rc");
    std::fs::write(&path, rc).unwrap();
    embed_resource::compile(&path, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
