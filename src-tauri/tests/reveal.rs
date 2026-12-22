#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 「在文件管理器中打开」：选中哪个路径、交给 explorer 的参数长什么样。
//! 不真的弹出资源管理器窗口，只测到启动之前。

use app_lib::engine::reveal::{reveal_target, Reveal};
use std::fs;

#[test]
fn existing_file_is_selected() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/a b")).unwrap();
    fs::write(dir.path().join("src/a b/中文.txt"), "x").unwrap();

    let target = reveal_target(dir.path().to_str().unwrap(), "src/a b/中文.txt").unwrap();
    let expected = dir.path().join("src").join("a b").join("中文.txt");
    assert_eq!(target, Reveal::Select(expected));
}

#[test]
fn folder_is_selected() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();

    let target = reveal_target(dir.path().to_str().unwrap(), "sub").unwrap();
    assert_eq!(target, Reveal::Select(dir.path().join("sub")));
}

#[test]
fn missing_file_opens_nearest_existing_folder() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("kept")).unwrap();
    let root = dir.path().to_str().unwrap();

    assert_eq!(
        reveal_target(root, "kept/deleted.txt").unwrap(),
        Reveal::Open(dir.path().join("kept"))
    );
    // 连目录都没了：一路退到仓库根，不会再往上
    assert_eq!(
        reveal_target(root, "gone/deep/deleted.txt").unwrap(),
        Reveal::Open(dir.path().to_path_buf())
    );
}

/// 目录后来变成了同名文件：不能把文件当文件夹打开（explorer 会用默认程序运行它）。
#[test]
fn parent_replaced_by_file_is_never_opened() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("tool.bat"), "x").unwrap();

    assert_eq!(
        reveal_target(dir.path().to_str().unwrap(), "tool.bat/old.txt").unwrap(),
        Reveal::Open(dir.path().to_path_buf())
    );
}

#[test]
fn paths_outside_the_repo_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    for bad in ["", "../x", "a/../../x", "/etc/passwd"] {
        assert!(reveal_target(root, bad).is_err(), "应当拒绝：{bad:?}");
    }
    #[cfg(windows)]
    for bad in [r"C:\Windows", r"..\x", r"\\server\share\x"] {
        assert!(reveal_target(root, bad).is_err(), "应当拒绝：{bad:?}");
    }
}

#[test]
fn missing_repo_folder_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let gone = dir.path().join("gone");
    let err = reveal_target(gone.to_str().unwrap(), "a.txt").unwrap_err();
    assert_eq!(err.code, "reveal");
}

/// explorer 自己解析命令行：引号只能包住路径，不能连 `/select,` 一起包；分隔符必须是反斜杠。
#[cfg(windows)]
#[test]
fn explorer_argument_quotes_only_the_path() {
    use app_lib::engine::reveal::explorer_arg;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a, b.txt"), "x").unwrap();
    // 仓库路径来自 git，用的是正斜杠
    let root = dir.path().to_str().unwrap().replace('\\', "/");

    let back = dir.path().to_str().unwrap();
    let select = reveal_target(&root, "a, b.txt").unwrap();
    assert_eq!(
        explorer_arg(&select).to_str().unwrap(),
        format!(r#"/select,"{back}\a, b.txt""#)
    );
    let open = reveal_target(&root, "gone.txt").unwrap();
    assert_eq!(
        explorer_arg(&open).to_str().unwrap(),
        format!(r#""{back}""#)
    );
}
