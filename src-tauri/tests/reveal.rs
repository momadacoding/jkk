#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 「在文件管理器中打开」：选中哪个路径。
//! 不真的弹出文件管理器窗口，只测到启动之前。

#[cfg(windows)]
use app_lib::engine::reveal::explorer_folder;
use app_lib::engine::reveal::{reveal_target, unix_command, Reveal};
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

/// 目录后来变成了同名文件：不能把文件当文件夹打开（shell 会运行它）。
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

/// macOS 上 `open Foo.app` 会运行它：删掉的文件原来在 .app 里时，退到的「文件夹」就是这个程序。
#[test]
fn macos_never_opens_an_app_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Foo.app");
    fs::create_dir(&app).unwrap();

    let target = reveal_target(dir.path().to_str().unwrap(), "Foo.app/gone.txt").unwrap();
    assert_eq!(target, Reveal::Open(app.clone()));
    let (program, args) = unix_command(&target, true);
    assert_eq!(program, "open");
    assert_eq!(args, ["-R".to_string(), app.display().to_string()]);
}

#[test]
fn linux_opens_the_containing_folder() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "x").unwrap();
    let root = dir.path().to_str().unwrap();

    for file in ["a.txt", "gone.txt"] {
        let (program, args) = unix_command(&reveal_target(root, file).unwrap(), false);
        assert_eq!(program, "xdg-open");
        assert_eq!(args, [dir.path().display().to_string()], "{file}");
    }
}

/// 仓库路径来自 git，用的是正斜杠；Windows 的 shell API 只认反斜杠。
#[cfg(windows)]
#[test]
fn forward_slashes_become_backslashes() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    fs::write(dir.path().join("sub/a, b.txt"), "x").unwrap();
    let back = dir.path().to_str().unwrap();
    let root = back.replace('\\', "/");

    let Reveal::Select(file) = reveal_target(&root, "sub/a, b.txt").unwrap() else {
        panic!("文件存在，应当选中");
    };
    assert_eq!(file.to_str().unwrap(), format!(r"{back}\sub\a, b.txt"));
    let Reveal::Open(folder) = reveal_target(&root, "sub/gone.txt").unwrap() else {
        panic!("文件不在，应当打开文件夹");
    };
    assert_eq!(folder.to_str().unwrap(), format!(r"{back}\sub"));
}

/// 仓库里有 `tools` 文件夹和同名的 `tools.bat` 时，打开文件夹不能变成运行那个脚本：
/// shell 按路径字符串找目标时会自己补扩展名。
#[cfg(windows)]
#[test]
#[ignore = "会真的弹出文件管理器窗口，改 reveal.rs 时手动跑：cargo test --test reveal -- --ignored"]
fn opening_a_folder_never_runs_a_script_with_the_same_name() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("tools")).unwrap();
    let marker = dir.path().join("ran.txt");
    fs::write(
        dir.path().join("tools.bat"),
        "@echo off\r\necho ran> \"%~dp0ran.txt\"\r\n",
    )
    .unwrap();

    app_lib::engine::reveal::reveal_in_file_manager(dir.path().to_str().unwrap(), "tools/gone.txt")
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(4));
    assert!(
        !marker.exists(),
        "运行了 tools.bat，而不是打开 tools 文件夹"
    );
}

#[cfg(windows)]
fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

/// 工具栏默认预设的「Explorer」。git 给的 worktree 路径是正斜杠，explorer.exe 不认，会打开「文档」。
#[cfg(windows)]
#[test]
fn explorer_command_with_a_folder_is_recognised() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("我的 repo & test");
    fs::create_dir(&folder).unwrap();
    let back = folder.to_str().unwrap();
    let forward = back.replace('\\', "/");

    for program in ["explorer", "explorer.exe", "Explorer.EXE"] {
        for arg in [back, &forward, &format!("{forward}/")] {
            let found = explorer_folder(program, &strings(&[arg]), None).unwrap();
            // 比字符串：Path 相等不区分两种斜杠
            assert_eq!(found.to_str().unwrap(), back, "{program} {arg}");
        }
    }
    // 相对路径按命令的工作目录算
    let parent = dir.path().to_str();
    let relative = strings(&["我的 repo & test"]);
    assert_eq!(
        explorer_folder("explorer", &relative, parent),
        Some(folder.clone())
    );
    assert_eq!(
        explorer_folder("explorer", &strings(&["."]), Some(&forward)),
        Some(folder)
    );
}

/// 其余写法照原样启动：带开关的、打开文件的、别的程序，以及写了完整路径指定要用资源管理器的。
#[cfg(windows)]
#[test]
fn other_commands_are_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    let file = dir.path().join("a.txt");
    fs::write(&file, "x").unwrap();
    let file = file.to_str().unwrap();
    let select = format!("/select,{file}");

    for (program, args) in [
        ("explorer", vec![]),
        ("explorer", vec![""]),
        ("explorer", vec![file]),
        ("explorer", vec!["/e"]),
        ("explorer", vec!["/"]),
        ("explorer", vec![&select]),
        ("explorer", vec!["/n", root]),
        ("explorer", vec![r"C:\definitely\not\here"]),
        ("explorer", vec!["shell:Downloads"]),
        ("code", vec![root]),
        (r"C:\Windows\explorer.exe", vec![root]),
        ("C:/Windows/explorer.exe", vec![root]),
    ] {
        assert_eq!(
            explorer_folder(program, &strings(&args), Some(root)),
            None,
            "{program} {args:?}"
        );
    }
}
