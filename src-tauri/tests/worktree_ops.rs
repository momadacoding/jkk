#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
use app_lib::commands::worktree as cmd;
use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn run_git(dir: &std::path::Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(args)
        .status()
        .expect("git not found");
    assert!(status.success(), "git {args:?} failed");
}

fn git_out(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// 盘上真实拼写。TempDir 给的是调用方拼写：CI runner 的 %TEMP% 带 8.3 短名
///（`C:\Users\RUNNER~1\...`），而 git 写登记/gitdir 一律归一成盘上真实拼写
///（实测：从别名路径进仓库，gitdir 里落的也是长名）。登记反查是精确匹配，
/// 两种拼写对不上会被当成「找不到登记」拒删。生产里入参来自 git 自己的输出，
/// 天然同族；测试要复刻这种形态，fixture 根目录必须先归一。
///
/// canonicalize 在 Windows 上返回 `\\?\` verbatim 前缀，git CLI 不认，剥掉；
/// UNC（`\\?\UNC\...`）不能剥，保持原样。
fn on_disk_spelling(path: &std::path::Path) -> std::path::PathBuf {
    let canon = path.canonicalize().unwrap();
    let s = canon.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => std::path::PathBuf::from(rest),
        _ => canon,
    }
}

/// 主仓库 + 一个位于 `<主仓库>/.worktrees/<name>` 的 worktree，
/// 复刻用户实际的目录布局。
fn repo_with_worktree(name: &str) -> (TempDir, std::path::PathBuf) {
    let dir = TempDir::new().unwrap();
    let main = on_disk_spelling(dir.path()).join("main");
    fs::create_dir_all(&main).unwrap();
    run_git(&main, &["init"]);
    run_git(&main, &["config", "user.email", "test@test.com"]);
    run_git(&main, &["config", "user.name", "Test"]);
    fs::write(main.join("a.txt"), "1").unwrap();
    run_git(&main, &["add", "."]);
    run_git(&main, &["commit", "-m", "c1"]);

    let wt = main.join(".worktrees").join(name);
    run_git(
        &main,
        &["worktree", "add", wt.to_str().unwrap(), "-b", name],
    );
    (dir, wt)
}

fn main_of(wt: &std::path::Path) -> std::path::PathBuf {
    wt.parent().unwrap().parent().unwrap().to_path_buf()
}

fn delete(
    main: &std::path::Path,
    wt: &std::path::Path,
    force: bool,
) -> app_lib::engine::worktree_ops::DeletedWorktree {
    cmd::delete_worktree(
        main.to_str().unwrap().to_string(),
        wt.to_str().unwrap().to_string(),
        force,
    )
    .expect("删除应当成功")
}

fn try_delete(
    main: &std::path::Path,
    wt: &std::path::Path,
    force: bool,
) -> app_lib::error::GitError {
    cmd::delete_worktree(
        main.to_str().unwrap().to_string(),
        wt.to_str().unwrap().to_string(),
        force,
    )
    .expect_err("这一步应当被拒绝")
}

#[test]
fn delete_moves_a_clean_worktree_out_of_the_way() {
    let (_dir, wt) = repo_with_worktree("feature");
    let main = main_of(&wt);

    let deleted = delete(&main, &wt, false);

    assert!(!wt.exists(), "原位置该空出来");
    assert!(
        !git_out(&main, &["worktree", "list"]).contains("feature"),
        "登记该没了"
    );
    // 东西进了回收站，不是被抹掉
    let slot = std::path::Path::new(&deleted.trash_path);
    assert!(
        slot.join("meta.json").exists(),
        "返回给前端的必须是已落名的正式槽位（正式标记就是 meta.json）"
    );
    assert!(
        slot.join("worktree").join("a.txt").exists(),
        "文件该在回收站里"
    );
    assert!(slot.join("admin").exists(), "管理目录也该一起进回收站");
}

/// 删掉之后同名分支要能立刻重新建 worktree。
///
/// 这一条排除的是「只搬工作树、把登记留成 prunable」那种做法：那样 git 会说
/// `'feature' is already used by worktree at ...`，用户删了马上重建就撞墙。
#[test]
fn the_branch_can_be_checked_out_again_right_after_deletion() {
    let (_dir, wt) = repo_with_worktree("feature");
    let main = main_of(&wt);

    delete(&main, &wt, false);

    let again = main.join(".worktrees").join("again");
    run_git(
        &main,
        &["worktree", "add", again.to_str().unwrap(), "feature"],
    );
    assert!(again.join("a.txt").exists());
}

/// 脏的 worktree 默认拦下来，而且**什么都不动**。
#[test]
fn a_dirty_worktree_is_refused_and_left_untouched() {
    let (_dir, wt) = repo_with_worktree("feature");
    let main = main_of(&wt);
    fs::write(wt.join("scratch.txt"), "untracked").unwrap();

    let err = try_delete(&main, &wt, false);

    assert_eq!(err.code, "worktree_dirty");
    // 干净的拒绝：目录、内容、登记全都原样
    assert!(wt.join("a.txt").exists());
    assert_eq!(
        fs::read_to_string(wt.join("scratch.txt")).unwrap(),
        "untracked"
    );
    assert!(
        git_out(&main, &["worktree", "list"]).contains("feature"),
        "登记不该被解除"
    );
    // 也不该留下空的回收站槽位
    let trash = main.join(".worktrees").join(".trash-v2");
    assert!(
        !trash.exists() || fs::read_dir(&trash).unwrap().count() == 0,
        "被拒绝的删除不该在回收站里留垃圾"
    );
}

/// 用户确认之后（force）脏的也能删，而且未提交的东西完整躺在回收站里。
#[test]
fn force_deletes_a_dirty_worktree_but_keeps_the_work_in_the_trash() {
    let (_dir, wt) = repo_with_worktree("feature");
    let main = main_of(&wt);
    fs::write(wt.join("scratch.txt"), "别弄丢我").unwrap();

    let deleted = delete(&main, &wt, true);

    assert!(!wt.exists());
    let saved = std::path::Path::new(&deleted.trash_path)
        .join("worktree")
        .join("scratch.txt");
    assert_eq!(
        fs::read_to_string(&saved).unwrap(),
        "别弄丢我",
        "未提交的东西必须原样留在回收站里"
    );
}

/// 被 `git worktree lock` 锁住的一律拒绝，force 也不放行。
///
/// 锁的判据在登记里而不在目录里。要是不预检就先搬目录，git 照样会因为锁拒绝，
/// 那时候目录已经进回收站了——这个测试钉住的就是「预检必须排在搬移前面」。
#[test]
fn a_locked_worktree_is_refused_even_with_force() {
    let (_dir, wt) = repo_with_worktree("feature");
    let main = main_of(&wt);
    run_git(
        &main,
        &[
            "worktree",
            "lock",
            wt.to_str().unwrap(),
            "--reason",
            "别删我",
        ],
    );

    for force in [false, true] {
        let err = try_delete(&main, &wt, force);
        assert_eq!(err.code, "worktree_locked", "force={force}");
        assert!(
            err.message.contains("别删我"),
            "该带上锁的理由：{}",
            err.message
        );
        assert!(wt.exists(), "force={force} 时目录被动了");
    }
}

/// 同一个目录换个写法，锁照样要拦住。
///
/// 锁检查比的是两个**来源不同**的字符串：`git worktree list` 报的路径，和调用方
/// 传进来的路径。只要它们指向同一个目录但写法不同，纯字符串比较就判成两个不同的
/// worktree，锁被漏过去，删除照常执行——**保护是往不安全的方向失效的**。
///
/// 这不是假想：GitHub Windows runner 的 TEMP 是 8.3 短名（`C:\Users\RUNNER~1\...`），
/// git 报的是展开后的长名，两边对不上，`a_locked_worktree_is_refused_even_with_force`
/// 在 CI 上就是这么红的。真实机器上 junction、subst 盘符、8.3 短名都能触发。
///
/// 这里用 junction 造别名：它和短名走的是同一条失效路径（两个字符串、一个目录），
/// 而且不需要提权、在本机就能复现。
#[cfg(windows)]
#[test]
fn the_lock_holds_even_when_the_path_is_spelled_differently() {
    let (_dir, wt) = repo_with_worktree("feature");
    let main = main_of(&wt);
    run_git(
        &main,
        &[
            "worktree",
            "lock",
            wt.to_str().unwrap(),
            "--reason",
            "别删我",
        ],
    );

    // main/alias -> main/.worktrees，于是 main/alias/feature 和 wt 是同一个目录
    let link = main.join("alias");
    junction(&link, &main.join(".worktrees"));
    let aliased = link.join("feature");
    assert!(aliased.join("a.txt").exists(), "别名路径该能读到同一份文件");

    for force in [false, true] {
        let err = cmd::delete_worktree(
            main.to_str().unwrap().to_string(),
            aliased.to_str().unwrap().to_string(),
            force,
        )
        .expect_err("锁住的 worktree 换个写法也必须被拒绝");
        assert_eq!(err.code, "worktree_locked", "force={force}");
        assert!(wt.exists(), "force={force} 时目录被动了");
    }
}

/// 取路径的 8.3 短名（`C:\Users\RUNNER~1\...`）。
///
/// 卷上可以关掉 8.3 名字生成，那种机器上 `%~sI` 原样吐回长名。返回 `None` 让用例
/// 显式跳过，而不是拿「短名==长名」凑一次没测到东西的假绿灯。
#[cfg(windows)]
fn short_path(p: &std::path::Path) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let out = Command::new("cmd")
        .arg("/c")
        .raw_arg(format!("for %I in (\"{}\") do @echo %~sI", p.display()))
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() || s.eq_ignore_ascii_case(&p.display().to_string()) {
        return None;
    }
    Some(s)
}

/// CI 上那次红灯的原样复现：调用方拿到的是 8.3 短名，git 报的是展开后的长名。
///
/// `the_lock_holds_even_when_the_path_is_spelled_differently` 用 junction 覆盖的是
/// 同一条失效路径，但短名才是 GitHub Windows runner 上的实际形态——两个都留着，
/// junction 那个保证任何机器都跑得到，这个保证真实事故形态被钉住。
#[cfg(windows)]
#[test]
fn the_lock_holds_when_the_caller_has_the_short_path() {
    let (_dir, wt) = repo_with_worktree("feature");
    let main = main_of(&wt);
    run_git(
        &main,
        &[
            "worktree",
            "lock",
            wt.to_str().unwrap(),
            "--reason",
            "别删我",
        ],
    );

    let Some(short) = short_path(&wt) else {
        eprintln!("这个卷关了 8.3 名字生成，跳过");
        return;
    };
    assert!(
        !short.eq_ignore_ascii_case(wt.to_str().unwrap()),
        "短名该和长名不同，否则这个用例什么都没测：{short}"
    );

    let err = cmd::delete_worktree(main.to_str().unwrap().to_string(), short.clone(), true)
        .expect_err("拿短名来删，锁一样要拦住");
    assert_eq!(err.code, "worktree_locked");
    assert!(wt.exists(), "目录被动了");
}

/// 主工作区一票否决——这一条破了就是把整个仓库的 `.git` 搬进回收站。
///
/// 原先这道保护是 git 给的（`fatal: '.' is a main working tree`）。改成由我们搬移
/// 之后 git 不再参与，保护必须自己补上。界面上禁着按钮不算数：那拦不住直接调命令。
#[test]
fn the_main_worktree_can_never_be_deleted() {
    let (_dir, wt) = repo_with_worktree("feature");
    let main = main_of(&wt);

    for force in [false, true] {
        let err = try_delete(&main, &main, force);
        assert_eq!(err.code, "worktree_is_main", "force={force}");
    }

    // 仓库还是完好的
    assert!(main.join(".git").exists(), "仓库的 .git 被动了");
    assert!(main.join("a.txt").exists());
    assert!(
        git_out(&main, &["worktree", "list"]).contains("feature"),
        "别的 worktree 也不该受影响"
    );
    let trash = main.join(".worktrees").join(".trash-v2");
    assert!(
        !trash.exists() || fs::read_dir(&trash).unwrap().count() == 0,
        "不该在回收站里留下任何东西"
    );
}

/// 工作树和管理目录必须**成对**搬进回收站。
///
/// index 存在管理目录 `.git/worktrees/<name>/index` 里，不在工作树目录内。只搬
/// 工作树的话暂存状态会丢，实测过。撤销功能删掉之后这条不变量反而更要紧：
/// 回收站里那份副本必须是完整的，用户手工捞回去才捞得全。
#[test]
fn the_worktree_and_its_admin_dir_move_together() {
    let (_dir, wt) = repo_with_worktree("feature");
    let main = main_of(&wt);
    fs::write(wt.join("s.txt"), "staged").unwrap();
    run_git(&main, &["-C", wt.to_str().unwrap(), "add", "s.txt"]);
    let before = git_out(&wt, &["status", "--porcelain"]);
    assert!(before.contains("A  s.txt"), "前提没造对：{before}");

    let deleted = delete(&main, &wt, true);

    let slot = std::path::Path::new(&deleted.trash_path);
    assert!(
        slot.join("worktree").join("s.txt").exists(),
        "工作树该整个进回收站"
    );
    assert!(
        slot.join("admin").join("index").exists(),
        "暂存区存在管理目录的 index 里，必须跟着一起进回收站"
    );
}

/// 往 worktree 里塞 n 个小文件，模拟装了依赖的 node_modules。
fn stuff(dir: &std::path::Path, n: usize) {
    for i in 0..n {
        let d = dir.join(format!("pkg{}", i / 100));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join(format!("f{i}.js")), "1").unwrap();
    }
}

/// 回收站条目数收敛到上限之内（清理在后台跑，给足等待时间）。
fn wait_trash_converged(trash: &std::path::Path) -> usize {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        let kept = fs::read_dir(trash).unwrap().count();
        if kept <= 5 || std::time::Instant::now() >= deadline {
            return kept;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// 回收站只留固定个数，旧的自动清掉，否则装了 node_modules 的工作树会把盘吃光。
#[test]
fn the_trash_keeps_only_the_most_recent_entries() {
    let (_dir, wt) = repo_with_worktree("w0");
    let main = main_of(&wt);
    delete(&main, &wt, false);
    for i in 1..8 {
        let name = format!("w{i}");
        let path = main.join(".worktrees").join(&name);
        run_git(
            &main,
            &["worktree", "add", path.to_str().unwrap(), "-b", &name],
        );
        delete(&main, &path, false);
    }

    let trash = main.join(".worktrees").join(".trash-v2");
    let kept = wait_trash_converged(&trash);
    assert!(kept <= 5, "回收站该只留最近 5 个，实际留了 {kept} 个");
    assert!(kept > 0, "不该清空");
}

/// 删除本身必须毫秒级返回，哪怕这次删除触发了对旧槽位的清理。
///
/// 回归背景：清理曾在删除命令里同步执行，而清掉一个装了依赖的工作树是
/// 分钟级操作（实测 10 万文件要两分多钟），用户的「删除」点击会替之前的
/// 回收站买单。改成后台清理后，删除的耗时与回收站里躺了什么无关。
///
/// 时限取 2 秒：同步清理 2 万文件实测 6 秒以上，毫秒级的搬移离时限有一个
/// 数量级的余量，正常负载下不会抖红。
#[test]
fn deleting_returns_fast_even_when_the_trash_needs_pruning() {
    let (_dir, wt) = repo_with_worktree("w0");
    let main = main_of(&wt);
    // 第一个槽位塞成大树，它就是第 6 次删除时该被清掉的 victim
    stuff(&wt.join("node_modules"), 20_000);
    delete(&main, &wt, true);
    for i in 1..5 {
        let name = format!("w{i}");
        let path = main.join(".worktrees").join(&name);
        run_git(
            &main,
            &["worktree", "add", path.to_str().unwrap(), "-b", &name],
        );
        delete(&main, &path, false);
    }

    let name = "w5".to_string();
    let path = main.join(".worktrees").join(&name);
    run_git(
        &main,
        &["worktree", "add", path.to_str().unwrap(), "-b", &name],
    );
    let started = std::time::Instant::now();
    delete(&main, &path, false);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "删除被回收站清理拖慢了：{:?}",
        started.elapsed()
    );

    // 后台清理最终要把 victim 清掉，磁盘不会漏
    let trash = main.join(".worktrees").join(".trash-v2");
    let kept = wait_trash_converged(&trash);
    assert!(kept <= 5, "后台清理该把回收站收敛到 5 个，实际 {kept} 个");
}

/// 等后台线程把某个条件做成，超时返回 false。
fn wait_until(cond: impl Fn() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    cond()
}

/// 造一个逻辑大小刚超过瘦身阈值的文件。`set_len` 只改长度不写数据，
/// 不会真往盘上写几十 MB。
fn big_file(path: &std::path::Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = fs::File::create(path).unwrap();
    file.set_len(app_lib::engine::worktree_ops::STRIP_THRESHOLD + 1)
        .unwrap();
}

/// 瘦身按 git 列出的顺序一条条删，而 `ls-files` 的输出按路径排序。放一个路径
/// 排在最后的大目录当哨兵：它没了，前面的候选就都已经处理过，这时再断言
/// 「该留的还在」才有意义——固定睡一会儿在慢机器上什么都证明不了。
/// 用到它的测试必须忽略 `node_modules/`。
const SENTINEL: &str = "zzz-sentinel/node_modules";

fn plant_sentinel(wt: &std::path::Path) {
    big_file(&wt.join(SENTINEL).join("blob"));
}

fn wait_strip_done(moved: &std::path::Path) -> bool {
    wait_until(|| !moved.join(SENTINEL).exists())
}

/// 提交一份 .gitignore，让后面造的东西处于「被忽略、未跟踪」的真实形态。
fn commit_gitignore(main: &std::path::Path, wt: &std::path::Path, rules: &str) {
    fs::write(wt.join(".gitignore"), rules).unwrap();
    run_git(main, &["-C", wt.to_str().unwrap(), "add", ".gitignore"]);
    run_git(
        main,
        &["-C", wt.to_str().unwrap(), "commit", "-m", "gitignore"],
    );
}

/// 回收站不收被 git 忽略的大东西：node_modules、cargo 的 target、大日志。
/// 一个 Tauri 工作树的 debug 构建动辄十几 GB，回收站留 5 个就能攒到上百 GB——
/// 这正是要修的事故。
///
/// 其余一律原样保留：跟踪的文件、未提交的文件（哪怕很大）、被忽略的小东西
/// （`.env`、`.idea/`、`dist/`、没装几个包的 node_modules）。
#[test]
fn the_trash_drops_big_ignored_entries_but_keeps_everything_else() {
    let (_dir, wt) = repo_with_worktree("heavy");
    let main = main_of(&wt);
    // src-tauri 里有跟踪文件，git 才会单独列出它下面的 target
    fs::create_dir_all(wt.join("src-tauri")).unwrap();
    fs::write(wt.join("src-tauri").join("Cargo.toml"), "[package]").unwrap();
    run_git(&main, &["-C", wt.to_str().unwrap(), "add", "src-tauri"]);
    commit_gitignore(
        &main,
        &wt,
        "node_modules/\ntarget\ndist/\n.env\n*.log\n.idea/\n",
    );

    stuff(&wt.join("node_modules"), 300);
    big_file(&wt.join("node_modules").join("pkg-big").join("binary.node"));
    big_file(&wt.join("src-tauri/target/debug/app.exe"));
    big_file(&wt.join("app.log"));
    // 被忽略但小：要么是唯一副本（密钥、本地配置），要么删了也省不出空间
    stuff(&wt.join("packages").join("p").join("node_modules"), 50);
    fs::write(wt.join(".env"), "SECRET=1").unwrap();
    fs::create_dir_all(wt.join(".idea")).unwrap();
    fs::write(wt.join(".idea").join("workspace.xml"), "<x/>").unwrap();
    fs::create_dir_all(wt.join("dist")).unwrap();
    fs::write(wt.join("dist").join("bundle.js"), "1").unwrap();
    // 很大但没被忽略：是用户的东西，多大都不能删
    big_file(&wt.join("recording.bin"));
    plant_sentinel(&wt);

    let deleted = delete(&main, &wt, true);
    let moved = std::path::Path::new(&deleted.trash_path).join("worktree");

    assert!(wait_strip_done(&moved), "后台瘦身没跑完");
    assert!(!moved.join("node_modules").exists(), "大 node_modules 该删");
    assert!(
        !moved.join("src-tauri/target").exists(),
        "cargo 的 target 该删"
    );
    assert!(!moved.join("app.log").exists(), "被忽略的大文件该删");
    assert!(moved.join("a.txt").exists(), "跟踪的文件该在");
    assert!(
        moved.join("src-tauri/Cargo.toml").exists(),
        "只删 target，不删它的父目录"
    );
    assert!(
        moved.join("recording.bin").exists(),
        "没被忽略的大文件不能删"
    );
    assert!(moved.join(".env").exists(), "被忽略的小文件该在");
    assert!(
        moved.join(".idea/workspace.xml").exists(),
        "被忽略的小目录该在"
    );
    assert!(moved.join("dist/bundle.js").exists(), "小的 dist 该在");
    assert!(
        moved.join("packages/p/node_modules").exists(),
        "没超过阈值的 node_modules 该在"
    );
}

/// 一个目录里只剩被忽略的东西时（切分支后跟踪文件消失就是这种形态），大的删、
/// 小的留：200MB 的 node_modules 旁边那个 `.env` 是密钥的唯一副本，不能因为
/// 同处一个「整体被忽略」的父目录就陪葬。
#[test]
fn a_small_secret_survives_next_to_a_big_dependency_dir() {
    let (_dir, wt) = repo_with_worktree("orphaned");
    let main = main_of(&wt);
    commit_gitignore(&main, &wt, "node_modules/\n.env\n");

    big_file(&wt.join("packages/foo/node_modules/pkg/binary.node"));
    fs::write(wt.join("packages/foo/.env"), "SECRET=唯一副本").unwrap();
    plant_sentinel(&wt);

    let deleted = delete(&main, &wt, true);
    let moved = std::path::Path::new(&deleted.trash_path).join("worktree");

    assert!(wait_strip_done(&moved), "后台瘦身没跑完");
    assert!(
        !moved.join("packages/foo/node_modules").exists(),
        "大的 node_modules 该删"
    );
    assert_eq!(
        fs::read_to_string(moved.join("packages/foo/.env")).unwrap(),
        "SECRET=唯一副本",
        "同目录下的小 .env 必须留着"
    );
}

/// 被忽略的目录里装着别的仓库时（`info/exclude` 藏起来的 clone、嵌套 worktree），
/// 再大也不删：它们自己的未提交改动外层 `git status` 看不见，脏检查拦不住。
#[test]
fn a_nested_repository_in_an_ignored_dir_is_kept() {
    let (_dir, wt) = repo_with_worktree("nesting");
    let main = main_of(&wt);
    commit_gitignore(&main, &wt, "node_modules/\nvendor-repos/\n");

    let inner = wt.join("vendor-repos").join("inner");
    fs::create_dir_all(&inner).unwrap();
    run_git(&inner, &["init"]);
    big_file(&inner.join("dataset.bin"));
    plant_sentinel(&wt);

    let deleted = delete(&main, &wt, true);
    let moved = std::path::Path::new(&deleted.trash_path).join("worktree");

    assert!(wait_strip_done(&moved), "后台瘦身没跑完");
    assert!(
        moved.join("vendor-repos/inner/dataset.bin").exists(),
        "嵌套仓库里的东西不能删"
    );
}

/// 被 git 跟踪的东西不在瘦身范围内，哪怕它所在的目录里还躺着被忽略的大文件：
/// 只删被忽略的那个，跟踪文件里没提交的改动只存在于回收站里，必须留着。
#[test]
fn tracked_files_survive_even_next_to_big_ignored_ones() {
    let (_dir, wt) = repo_with_worktree("vendored");
    let main = main_of(&wt);
    commit_gitignore(&main, &wt, "node_modules/\n");

    let vendored = wt.join("vendor").join("node_modules");
    fs::create_dir_all(&vendored).unwrap();
    fs::write(vendored.join("patched.js"), "v1").unwrap();
    run_git(&main, &["-C", wt.to_str().unwrap(), "add", "-f", "vendor"]);
    run_git(
        &main,
        &["-C", wt.to_str().unwrap(), "commit", "-m", "vendor"],
    );
    fs::write(vendored.join("patched.js"), "v2 未提交").unwrap();
    big_file(&vendored.join("cache.bin"));
    plant_sentinel(&wt);

    let deleted = delete(&main, &wt, true);
    let moved = std::path::Path::new(&deleted.trash_path).join("worktree");

    assert!(wait_strip_done(&moved), "后台瘦身没跑完");
    assert!(
        !moved.join("vendor/node_modules/cache.bin").exists(),
        "被忽略的大文件该删"
    );
    assert_eq!(
        fs::read_to_string(moved.join("vendor/node_modules/patched.js")).unwrap(),
        "v2 未提交",
        "被跟踪的文件必须原样保留"
    );
}

/// 删除一个 worktree 时，即使目录在后台被清理着，删除本身也必须毫秒级返回——
/// 清 node_modules 是分钟级的，不能让用户的点击替它买单。
#[test]
fn stripping_does_not_slow_the_delete_down() {
    let (_dir, wt) = repo_with_worktree("big");
    let main = main_of(&wt);
    commit_gitignore(&main, &wt, "node_modules/\n");
    stuff(&wt.join("node_modules"), 20_000);
    big_file(&wt.join("node_modules").join("binary.node"));

    let started = std::time::Instant::now();
    let deleted = delete(&main, &wt, false);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "删除被清理拖慢了：{:?}",
        started.elapsed()
    );

    let moved = std::path::Path::new(&deleted.trash_path).join("worktree");
    assert!(
        wait_until(|| !moved.join("node_modules").exists()),
        "后台最终要把 node_modules 清掉"
    );
}

/// 瘦身绝不能跟进 junction：pnpm 在 Windows 上就是用 junction 把包连进
/// node_modules 的，链接可能指向仓库外。
///
/// 另一条通道是**路径中间**的 junction：`linked/` 本身就是指向仓库外的链接，
/// 外面恰好有个大 `node_modules`。Windows 上 git 会进 junction，真的会把
/// `linked/node_modules/` 列成候选（实测），拼出来的路径落在仓库外，不能删。
#[cfg(windows)]
#[test]
fn stripping_never_follows_junctions() {
    let (dir, wt) = repo_with_worktree("linked");
    let main = main_of(&wt);
    commit_gitignore(&main, &wt, "node_modules/\n");

    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("important.txt"), "仓库外的数据").unwrap();
    big_file(&outside.join("node_modules").join("important.bin"));

    big_file(&wt.join("node_modules").join("binary.node"));
    junction(&wt.join("node_modules").join("external"), &outside);
    junction(&wt.join("linked"), &outside);
    plant_sentinel(&wt);

    let deleted = delete(&main, &wt, true);
    let moved = std::path::Path::new(&deleted.trash_path).join("worktree");

    assert!(wait_strip_done(&moved), "后台瘦身没跑完");
    assert!(
        !moved.join("node_modules").exists(),
        "工作树自己的 node_modules 该被清掉"
    );
    assert!(
        outside.join("important.txt").exists(),
        "node_modules 里的 junction 被跟进去了"
    );
    assert!(
        outside.join("node_modules").join("important.bin").exists(),
        "路径中间的 junction 被跟进去了，删到了仓库外的 node_modules"
    );
}

/// 删掉 worktree 不会动里面做的提交——提交对象在共享的对象库里，
/// 分支引用也在共享的 refs 里，worktree 目录只是一份检出。
#[test]
fn commits_made_in_the_worktree_survive_its_deletion() {
    let (_dir, wt) = repo_with_worktree("hasWork");
    let main = main_of(&wt);
    fs::write(wt.join("work.txt"), "在 worktree 里做的活").unwrap();
    run_git(&main, &["-C", wt.to_str().unwrap(), "add", "work.txt"]);
    run_git(
        &main,
        &["-C", wt.to_str().unwrap(), "commit", "-m", "wt commit"],
    );

    delete(&main, &wt, false);

    let out = git_out(&main, &["show", "hasWork:work.txt"]);
    assert_eq!(out.trim(), "在 worktree 里做的活", "分支上的提交该还在");
}

/// 造一个 junction（Windows 上 pnpm 就是用它连 node_modules 的）。
#[cfg(windows)]
fn junction(link: &std::path::Path, target: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    // mklink 是 cmd 的内建命令，整条命令要当成一个字符串交给 /c
    let out = Command::new("cmd")
        .arg("/c")
        .raw_arg(format!(
            "mklink /J \"{}\" \"{}\"",
            link.display(),
            target.display()
        ))
        .output()
        .expect("cmd 起不来");
    assert!(
        out.status.success(),
        "mklink 失败: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

/// **删除绝不能跟进 junction 去动链接指向的地方。**
///
/// 这是整个改造最重要的安全收益。原先走 `git worktree remove`，而 git **会**跟进
/// junction 把目标里的东西删掉（改造前单独验证过）；worktree 里只要有一个指向仓库外
/// 的链接，删 worktree 就会连累外面的数据。
///
/// 改成搬移之后 git 不再碰任何文件，rename 只动目录项本身，这条通道就断了。
#[cfg(windows)]
#[test]
fn deleting_never_touches_what_a_junction_points_at() {
    let (dir, wt) = repo_with_worktree("linky");
    let main = main_of(&wt);

    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(
        outside.join("important.txt"),
        "仓库外的数据，跟进删就是事故",
    )
    .unwrap();

    let nm = wt.join("nm");
    fs::create_dir_all(&nm).unwrap();
    junction(&nm.join("external"), &outside);
    fs::write(wt.join(".gitignore"), "nm/\n").unwrap();
    run_git(&main, &["-C", wt.to_str().unwrap(), "add", ".gitignore"]);
    run_git(
        &main,
        &["-C", wt.to_str().unwrap(), "commit", "-m", "ignore nm"],
    );

    delete(&main, &wt, false);

    assert!(!wt.exists(), "worktree 该被搬走");
    assert!(
        outside.join("important.txt").exists(),
        "链接指向的外部数据被删掉了——这正是改造要消灭的事故"
    );
}

/// 目录已经丢了（prunable）的 worktree 也必须删得掉，删完分支不再被登记挡着。
///
/// 真实形态：用户或别的工具手动删过目录，只剩登记。这种状态下 git 照样拒绝
/// `branch -D`（实测），界面删分支勾上「连 worktree 一起删」时就得能收拾它。
/// 此时盘上没有要保护的用户数据，但登记本身仍进回收站，不直接抹掉。
#[test]
fn a_worktree_whose_directory_is_gone_can_still_be_deleted() {
    let (_dir, wt) = repo_with_worktree("gone");
    let main = main_of(&wt);
    fs::remove_dir_all(&wt).unwrap();

    let deleted = delete(&main, &wt, false);

    assert!(
        !git_out(&main, &["worktree", "list"]).contains("gone"),
        "登记该清掉，branch -D 不再被挡"
    );
    run_git(&main, &["branch", "-D", "gone"]);
    // 槽位里只有管理目录，没有工作树部分
    let slot = std::path::Path::new(&deleted.trash_path);
    assert!(slot.join("admin").exists(), "管理目录该进回收站");
    assert!(!slot.join("worktree").exists(), "丢了的工作树变不出来");
}

/// 把 worktree 弄成「删了一半」：目录还在，`.git` 文件和其余内容都没了，只剩
/// `leftovers` 里的文件。实测形态：Windows 上 worktree remove 栽在中途，留下空目录，
/// `git worktree list` 标 `prunable gitdir file points to non-existent location`。
fn half_remove(wt: &std::path::Path, leftovers: &[&str]) {
    fs::remove_dir_all(wt).unwrap();
    fs::create_dir_all(wt).unwrap();
    for name in leftovers {
        fs::write(wt.join(name), "leftover").unwrap();
    }
    assert!(!wt.join(".git").exists(), "前提没造对：.git 还在");
}

/// 删了一半的 worktree 不能被当成主工作区拒掉。
///
/// 目录里没有 `.git`，git 在里面会一路往上找到主仓库，`--absolute-git-dir` 和
/// `--git-common-dir` 都是主仓库的 `.git`，原先的主工作区判据因此误报
/// `worktree_is_main`。主仓库特意弄脏：要是修复后还在那个目录里跑 status，拿到的
/// 是主仓库的脏状态，这一条会以 `worktree_dirty` 红掉。
#[test]
fn a_half_removed_worktree_is_not_mistaken_for_the_main_one() {
    let (_dir, wt) = repo_with_worktree("half");
    let main = main_of(&wt);
    fs::write(main.join("dirty.txt"), "main is dirty").unwrap();
    half_remove(&wt, &[]);

    let deleted = delete(&main, &wt, false);

    assert!(
        !git_out(&main, &["worktree", "list"]).contains("half"),
        "登记该清掉，branch -D 不再被挡"
    );
    run_git(&main, &["branch", "-D", "half"]);
    assert!(!wt.exists(), "空目录该一起挪走");
    let slot = std::path::Path::new(&deleted.trash_path);
    assert!(slot.join("admin").exists(), "管理目录该进回收站");
    assert!(slot.join("worktree").is_dir(), "残留目录该进回收站");
    // 主仓库原样
    assert!(main.join(".git").is_dir(), "主仓库的 .git 被动了");
    assert!(main.join("dirty.txt").exists());
}

/// 删了一半、但目录里还剩东西：git 没法判断那些东西要不要，按「坏了的 worktree」
/// 要求确认（`worktree_broken` → 界面升级成「仍要删除」），确认后整个进回收站。
#[test]
fn a_half_removed_worktree_with_leftovers_needs_force() {
    let (_dir, wt) = repo_with_worktree("half");
    let main = main_of(&wt);
    half_remove(&wt, &["notes.txt"]);

    let err = try_delete(&main, &wt, false);
    assert_eq!(err.code, "worktree_broken", "{}", err.message);
    assert!(wt.join("notes.txt").exists(), "没确认就动了残留");
    assert!(
        git_out(&main, &["worktree", "list"]).contains("half"),
        "没确认就动了登记"
    );

    let deleted = delete(&main, &wt, true);

    let slot = std::path::Path::new(&deleted.trash_path);
    assert!(
        slot.join("worktree").join("notes.txt").exists(),
        "残留内容该进回收站，不是被抹掉"
    );
    assert!(slot.join("admin").exists());
    assert!(!git_out(&main, &["worktree", "list"]).contains("half"));
}

/// 同一目录可以有两种拼写：8.3 短名（`RUNNER~1`）和长名。CI runner 的 %TEMP%
/// 就带短名，上面那个「目录已丢」的用例曾在那里红过——登记反查是精确匹配，
/// 别名拼写必须**拒绝**（over-refusal 是安全方向，绝不猜着去搬别人的登记）；
/// 归一回盘上真实拼写（= git 登记的拼写）后，同一个 worktree 必须删得掉。
#[cfg(windows)]
#[test]
fn a_gone_worktree_refuses_an_aliased_spelling_of_its_path() {
    let (_dir, wt) = repo_with_worktree("gone");
    let main = main_of(&wt);
    // 别名必须在目录还在盘上时取；删掉之后 8.3 解析无从谈起
    let aliased = short_spelling(&wt);
    if aliased == wt {
        eprintln!("跳过：本机临时卷未启用 8.3 短名");
        return;
    }
    fs::remove_dir_all(&wt).unwrap();

    let err = try_delete(&main, &aliased, false);
    assert_eq!(
        err.code, "worktree_not_registered",
        "别名拼写必须按「找不到登记」拒绝，不能折叠匹配：{} / {}",
        err.code, err.message
    );

    // 归一成盘上真实拼写后（fixture 已经归一），同一个 worktree 删得掉
    delete(&main, &wt, false);
    assert!(
        !git_out(&main, &["worktree", "list"]).contains("gone"),
        "登记该清掉"
    );
}

/// 盘上路径的 8.3 短名拼写。卷上没启用 8.3 时返回原样（调用方据此跳过）。
#[cfg(windows)]
fn short_spelling(path: &std::path::Path) -> std::path::PathBuf {
    use std::os::windows::process::CommandExt;
    // 必须 raw_arg：Rust 会把内嵌引号转义成 \"，cmd 不认反斜杠转义，
    // 多出来的反斜杠会让路径变成非法名（os error 123）
    let out = Command::new("cmd")
        .arg("/c")
        .raw_arg(format!("for %I in (\"{}\") do @echo %~sI", path.display()))
        .output()
        .expect("cmd 起不来");
    assert!(out.status.success());
    std::path::PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
}

/// pnpm 那种「目标带点、排序在链接前面」的布局，原先会让 git 递归删除栽在死链接上、
/// 删一半放弃。改成搬移之后根本不存在「删一半」这个状态。
#[cfg(windows)]
#[test]
fn a_pnpm_style_worktree_moves_in_one_piece() {
    let (_dir, wt) = repo_with_worktree("pnpmish");
    let main = main_of(&wt);
    let nm = wt.join("nm");
    let store = nm.join(".store").join("pkg");
    fs::create_dir_all(&store).unwrap();
    fs::write(store.join("index.js"), "1").unwrap();
    junction(&nm.join("zlib"), &store);
    fs::write(wt.join(".gitignore"), "nm/\n").unwrap();
    run_git(&main, &["-C", wt.to_str().unwrap(), "add", ".gitignore"]);
    run_git(
        &main,
        &["-C", wt.to_str().unwrap(), "commit", "-m", "ignore nm"],
    );

    let deleted = delete(&main, &wt, false);

    assert!(!wt.exists(), "原位置该空出来");
    let moved = std::path::Path::new(&deleted.trash_path).join("worktree");
    assert!(
        moved
            .join("nm")
            .join(".store")
            .join("pkg")
            .join("index.js")
            .exists(),
        "整棵树该原样搬过去"
    );
}

/// 回收站清理依赖的那条不变量：**解链接，不跟进目标**。
///
/// 槽位里存的是原样搬进来的工作树，node_modules 里几千个 junction，跟进去删等于
/// 把链接指向的东西一并抹掉——这一条破了就是丢数据，不是体验问题。
///
/// 直接测 `remove_dir_all` 本身：既然把安全性完全押在这个标准库函数上，就直接把它钉住。
#[cfg(windows)]
#[test]
fn trash_pruning_unlinks_junctions_instead_of_following_them() {
    let dir = TempDir::new().unwrap();

    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("important.txt"), "不能被删掉").unwrap();

    let victim = dir.path().join("victim");
    fs::create_dir_all(victim.join("nm")).unwrap();
    junction(&victim.join("nm").join("external"), &outside);

    fs::remove_dir_all(&victim).unwrap();

    assert!(!victim.exists());
    assert!(
        outside.join("important.txt").exists(),
        "链接指向的外部数据被删掉了"
    );
}

/// 死链接（目标已经没了的 junction）也要能删掉——git 正是栽在这上面。
#[cfg(windows)]
#[test]
fn trash_pruning_handles_dead_junctions() {
    let dir = TempDir::new().unwrap();
    let nm = dir.path().join("nm");
    let store = nm.join(".store").join("pkg");
    fs::create_dir_all(&store).unwrap();
    fs::write(store.join("index.js"), "1").unwrap();
    junction(&nm.join("zlib"), &store);
    fs::remove_dir_all(nm.join(".store")).unwrap(); // 制造死链接

    fs::remove_dir_all(&nm).expect("含死链接的目录也该删得掉");
    assert!(!nm.exists());
}

#[test]
fn create_puts_the_worktree_under_dot_worktrees() {
    let (_dir, wt) = repo_with_worktree("first");
    let main = main_of(&wt);

    cmd::create_worktree(
        main.to_str().unwrap().to_string(),
        "second".to_string(),
        None,
    )
    .unwrap();

    let created = main.join(".worktrees").join("second");
    assert!(
        created.exists(),
        "应该建在 .worktrees 下面，实际没有：{created:?}"
    );
    assert!(created.join("a.txt").exists(), "worktree 里应该有仓库内容");
}

#[test]
fn create_surfaces_the_real_git_error() {
    let (_dir, wt) = repo_with_worktree("feature");
    let main = main_of(&wt);

    // 同名再建一次，git 会说分支已被占用
    let err = cmd::create_worktree(
        main.to_str().unwrap().to_string(),
        "feature".to_string(),
        None,
    )
    .expect_err("重名的 worktree 应该失败");
    assert_eq!(err.code, "git_cli");
    assert!(!err.message.is_empty());
    assert!(
        !err.message.contains("worktree add failed"),
        "这是我们自造的占位文案，不是 git 的原文：{}",
        err.message,
    );
}

/// 起一个工作目录停在 `cwd` 的空转 cmd，**不是本测试进程的后代**：经 PowerShell 的
/// Start-Process 起，起它的 powershell 随即退出。复刻真实案例：一个父进程早已退出的
/// 孤儿（当时是 Codex 的 broker）把 worktree 当工作目录挂着，删除一直失败。本进程直接
/// 起的子进程会被认成「本应用自己的」，不给结束。
#[cfg(windows)]
struct Orphan(u32);

#[cfg(windows)]
impl Orphan {
    fn start_in(cwd: &std::path::Path) -> Self {
        let script = format!(
            "(Start-Process -FilePath cmd.exe -ArgumentList '/k' -WorkingDirectory '{}' \
             -WindowStyle Hidden -PassThru).Id",
            cwd.display()
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .unwrap();
        let pid = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        // 等它真的把 cwd 设进去
        std::thread::sleep(std::time::Duration::from_millis(600));
        Orphan(pid)
    }

    fn alive(&self) -> bool {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {}", self.0), "/NH"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&self.0.to_string())
    }
}

#[cfg(windows)]
impl Drop for Orphan {
    fn drop(&mut self) {
        let _ = Command::new("taskkill")
            .args(["/F", "/PID", &self.0.to_string()])
            .output();
    }
}

/// 整条路：删除撞上 `worktree_busy` → 报错里点名进程 → 列出持有者 → 结束它 → 再删成功。
#[cfg(windows)]
#[test]
fn a_worktree_held_as_a_working_directory_can_be_freed_and_deleted() {
    let (_dir, wt) = repo_with_worktree("held");
    let main = main_of(&wt);
    let (main_s, wt_s) = (
        main.to_str().unwrap().to_string(),
        wt.to_str().unwrap().to_string(),
    );
    let src = wt.join("src");
    fs::create_dir_all(&src).unwrap();
    let orphan = Orphan::start_in(&src);
    let pid = orphan.0;

    let busy = try_delete(&main, &wt, false);
    assert_eq!(busy.code, "worktree_busy");
    assert!(
        busy.message.contains(&format!("PID {pid}")),
        "报错该点名占着它的进程：{}",
        busy.message
    );
    let holders = cmd::worktree_holders(main_s.clone(), wt_s.clone()).unwrap();
    let h = holders
        .iter()
        .find(|h| h.pid == pid)
        .unwrap_or_else(|| panic!("该列出 {pid}：{holders:?}"));
    assert!(h.killable, "{h:?}");

    cmd::terminate_worktree_holder(main_s, wt_s, pid, Some(h.path.clone())).unwrap();
    assert!(!orphan.alive(), "结束之后进程该已退出");

    delete(&main, &wt, false);
    assert!(!wt.exists(), "进程结束后该删得掉");
}

/// 只认这个仓库登记在册的 linked worktree：别的目录、主工作区都不查也不结束。
/// 否则前端传个用户目录进来，半个系统的进程都成了「持有者」。
#[test]
fn holders_are_only_looked_up_for_registered_linked_worktrees() {
    let (dir, wt) = repo_with_worktree("feature");
    let main = main_of(&wt);
    let main_s = main.to_str().unwrap().to_string();
    let elsewhere = dir.path().to_string_lossy().to_string();

    for target in [elsewhere, main_s.clone()] {
        let err = cmd::worktree_holders(main_s.clone(), target.clone()).unwrap_err();
        assert_eq!(err.code, "worktree_not_registered", "{target}");
        let err = cmd::terminate_worktree_holder(main_s.clone(), target.clone(), u32::MAX, None)
            .unwrap_err();
        assert_eq!(err.code, "worktree_not_registered", "{target}");
    }
}

/// 后台自动 Fetch 正好在这个 worktree 里跑着（卡在连不上的远程）时，删除要先让它停下：它的工作目录就是
/// 这个 worktree，Windows 上占着就移不走（后台 Fetch 的独立 review 第 8 条）。
#[test]
fn a_background_fetch_inside_the_worktree_does_not_block_deletion() {
    use app_lib::engine::auto_fetch::{global, Outcome};
    let (_dir, wt) = repo_with_worktree("feat-x");
    for args in [
        ["remote", "add", "origin", "ssh://example.invalid/x.git"].as_slice(),
        &["config", "ssh.variant", "ssh"],
        &[
            "config",
            "core.sshCommand",
            "echo up > ../ssh-started; sleep 60; :",
        ],
    ] {
        run_git(&main_of(&wt), args);
    }
    let started = wt.parent().unwrap().join("ssh-started");
    let path = wt.to_str().unwrap().to_string();
    let fetch = std::thread::spawn(move || {
        global()
            .check(&path, Some(std::time::Duration::ZERO))
            .unwrap()
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !started.exists() {
        assert!(std::time::Instant::now() < deadline, "后台 fetch 没有开始");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    delete(&main_of(&wt), &wt, false);
    assert!(!wt.exists());
    assert_eq!(fetch.join().unwrap().outcome, Outcome::Yielded);
}

fn status(dir: &std::path::Path) -> String {
    git_out(dir, &["status", "--porcelain", "-uall"])
}

/// 仓库没有忽略 `.worktrees/` 时，新建和删除都不能弄出未跟踪文件，否则「全部暂存」会收进去。
#[test]
fn worktrees_and_the_trash_never_show_up_as_untracked() {
    let dir = TempDir::new().unwrap();
    let main = on_disk_spelling(dir.path()).join("main");
    fs::create_dir_all(&main).unwrap();
    run_git(&main, &["init"]);
    run_git(&main, &["config", "user.email", "test@test.com"]);
    run_git(&main, &["config", "user.name", "Test"]);
    fs::write(main.join("a.txt"), "1").unwrap();
    run_git(&main, &["add", "."]);
    run_git(&main, &["commit", "-m", "c1"]);
    let path = main.to_str().unwrap().to_string();

    cmd::create_worktree(path, "wt".into(), Some("wt".into())).unwrap();
    assert_eq!(status(&main), "");
    // worktree 里面照常看得到新文件
    let wt = main.join(".worktrees").join("wt");
    fs::write(wt.join("new.txt"), "x").unwrap();
    assert_eq!(status(&wt).trim(), "?? new.txt");

    // 别处建的 worktree、旧版留下的仓库：删除时也要补上
    fs::remove_file(main.join(".worktrees").join(".gitignore")).unwrap();
    delete(&main, &wt, true);
    assert_eq!(status(&main), "");
}

#[test]
fn an_existing_ignore_file_in_the_worktrees_folder_is_left_alone() {
    let (_dir, wt) = repo_with_worktree("keep-ignore");
    let main = main_of(&wt);
    let file = main.join(".worktrees").join(".gitignore");
    fs::write(&file, "mine\n").unwrap();
    delete(&main, &wt, false);
    assert_eq!(fs::read_to_string(&file).unwrap(), "mine\n");
}

/// 停在游离 HEAD 上的提交删完就没有引用了，要能事先数出来。
#[test]
fn commits_that_only_a_detached_worktree_holds_are_counted() {
    use app_lib::engine::worktree_ops::worktree_delete_info;
    let (_dir, wt) = repo_with_worktree("only-here");
    let main = main_of(&wt);
    let info = || worktree_delete_info(main.to_str().unwrap(), wt.to_str().unwrap()).unwrap();
    run_git(&wt, &["commit", "--allow-empty", "-m", "on branch"]);
    assert_eq!(
        (info().branch.as_str(), info().only_here),
        ("only-here", Some(0))
    );

    run_git(&wt, &["checkout", "--detach"]);
    assert_eq!(
        (info().branch.as_str(), info().only_here),
        ("detached", Some(0))
    );
    run_git(&wt, &["commit", "--allow-empty", "-m", "lost 1"]);
    run_git(&wt, &["commit", "--allow-empty", "-m", "lost 2"]);
    assert_eq!(info().only_here, Some(2));
    // 有 tag 指着就不会丢
    run_git(&wt, &["tag", "keep"]);
    assert_eq!(info().only_here, Some(0));

    // 目录已经没了的也数得出来，登记还在
    run_git(&wt, &["tag", "-d", "keep"]);
    fs::remove_dir_all(&wt).unwrap();
    assert_eq!(info().only_here, Some(2));
}

/// 浅克隆的截断点记在主仓库的 .git 里，从别的 worktree 打开时也要认得。
#[test]
fn commits_only_here_are_counted_right_in_a_shallow_clone_opened_from_another_worktree() {
    use app_lib::engine::worktree_ops::worktree_delete_info;
    let (dir, wt) = repo_with_worktree("origin-side");
    let origin = main_of(&wt);
    for n in 0..3 {
        run_git(&origin, &["commit", "--allow-empty", "-m", &n.to_string()]);
    }
    let main = on_disk_spelling(dir.path()).join("shallow");
    let url = format!("file:///{}", origin.to_str().unwrap().replace('\\', "/"));
    let to = main.to_str().unwrap();
    run_git(dir.path(), &["clone", "--depth", "1", &url, to]);
    run_git(&main, &["config", "user.email", "test@test.com"]);
    run_git(&main, &["config", "user.name", "Test"]);
    let (a, b) = (main.join(".worktrees/a"), main.join(".worktrees/b"));
    run_git(&main, &["worktree", "add", "--detach", a.to_str().unwrap()]);
    run_git(&main, &["worktree", "add", b.to_str().unwrap(), "-b", "b"]);
    for n in 0..3 {
        run_git(&a, &["commit", "--allow-empty", "-m", &n.to_string()]);
    }
    let info = |tree: &std::path::Path| {
        worktree_delete_info(b.to_str().unwrap(), tree.to_str().unwrap()).unwrap()
    };
    assert_eq!(info(&a).only_here, Some(3));
    assert_eq!(info(&main).only_here, Some(0));
}

/// stash 一删，只有它指着的提交照样没了，不能算留得住。
#[test]
fn a_commit_held_only_by_a_stash_still_counts_as_lost() {
    use app_lib::engine::worktree_ops::worktree_delete_info;
    let (_dir, wt) = repo_with_worktree("stash-only");
    let main = main_of(&wt);
    run_git(&wt, &["checkout", "--detach"]);
    run_git(&wt, &["commit", "--allow-empty", "-m", "lost"]);
    fs::write(wt.join("a.txt"), "changed").unwrap();
    run_git(&wt, &["stash"]);
    let info = worktree_delete_info(main.to_str().unwrap(), wt.to_str().unwrap()).unwrap();
    assert_eq!(info.only_here, Some(1));
}

/// 一条坏引用不能挡住删除，也不能当成「没有会丢的」。
#[test]
fn a_broken_ref_makes_the_count_unknown_instead_of_failing() {
    use app_lib::engine::worktree_ops::worktree_delete_info;
    let (_dir, wt) = repo_with_worktree("broken-ref");
    let main = main_of(&wt);
    run_git(&wt, &["checkout", "--detach"]);
    let missing = "1234567890123456789012345678901234567890\n";
    fs::write(main.join(".git/refs/heads/bad"), missing).unwrap();
    let info = worktree_delete_info(main.to_str().unwrap(), wt.to_str().unwrap()).unwrap();
    assert_eq!(info.only_here, None);
}
