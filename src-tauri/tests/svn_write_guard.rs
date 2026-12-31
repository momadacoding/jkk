#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 守住「同步进行中，所有写操作必须拒绝」这条约束（spec §5.1）。
//!
//! 扫源码而不是靠 review 盯着——理由与 `commands_are_async.rs` 完全一样：
//! 新增一个写方法时忘记加守卫是**无声的**，编译器和 clippy 都不会报，而后果是
//! 同步跑到一半被一次 stage / checkout 从中间插进来。
//!
//! # 分类表必须**穷尽**，这是第一版的教训
//!
//! 第一版把写方法写成一份硬编码清单，然后只断言「清单里的都有守卫」。
//! 2026-09-25 独立 review 指出它抓不到它自己声称要抓的那件事：**新增**一个
//! 写方法而忘了加守卫时，那个方法根本不在清单里，测试照样绿。
//!
//! 现在改成：先把 `impl Vcs for SvnGitBackend` 里**实际存在**的方法全部枚举
//! 出来，任何一个没被归类到「写」或「读」的，测试直接失败并要求作者归类。
//! 于是「新增方法」这条路上必然会撞到这道门。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// 写方法：必须有 `assert_not_syncing`。
const WRITE_METHODS: &[&str] = &[
    "stage",
    "unstage",
    "stage_block",
    "unstage_block",
    "discard",
    "commit",
    "create_branch",
    "delete_branch",
    "rename_branch",
    "checkout",
    "stash_push",
    "stash_apply",
    "stash_pop",
    "stash_drop",
    "stash_store",
];

/// 读方法：**不得**有守卫。spec §5.1 明确要求读操作不阻塞——同步期间界面还要
/// 显示状态，把读也挡掉等于在最需要看清状况的时候把灯关了。
const READ_METHODS: &[&str] = &[
    "capabilities",
    "open",
    "graph",
    "status",
    "status_paths",
    "diff",
    "list_stashes",
];

fn svn_backend_src() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("core/src/vcs/svn.rs");
    fs::read_to_string(&path).expect("读不到 core/src/vcs/svn.rs")
}

/// `impl Vcs for SvnGitBackend` 块里实际写着的方法名。
///
/// 只取那个 impl 块，不取 `impl SvnGitBackend`（`open()` 构造函数在那边，
/// 与 trait 的 `open()` 重名但不是一回事）。
fn trait_methods(src: &str) -> BTreeSet<String> {
    let start = src
        .find("impl Vcs for SvnGitBackend {")
        .expect("找不到 `impl Vcs for SvnGitBackend` 块——重命名了？");
    let body = &src[start..];
    let mut out = BTreeSet::new();
    for line in body.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("fn ") {
            if let Some(name) = rest.split('(').next() {
                out.insert(name.to_string());
            }
        }
        // impl 块结束
        if line == "}" {
            break;
        }
    }
    out
}

/// 取某个方法从签名到下一个 `    fn ` 之间的方法体。
fn method_body<'a>(src: &'a str, name: &str) -> &'a str {
    let sig = format!("    fn {name}(");
    let start = src
        .find(&sig)
        .unwrap_or_else(|| panic!("`{name}` 在 core/src/vcs/svn.rs 里找不到——方法改名了？"));
    let rest = &src[start + sig.len()..];
    let end = rest.find("\n    fn ").unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn every_trait_method_is_classified_as_read_or_write() {
    // **这条是那道门。** 新增一个方法而不归类，这里就红——作者被迫回答
    // 「它是读还是写」，而那正是会被忘掉的那个判断。
    let src = svn_backend_src();
    let actual = trait_methods(&src);

    let classified: BTreeSet<String> = WRITE_METHODS
        .iter()
        .chain(READ_METHODS.iter())
        .map(|s| s.to_string())
        .collect();

    let unclassified: Vec<&String> = actual.difference(&classified).collect();
    assert!(
        unclassified.is_empty(),
        "`impl Vcs for SvnGitBackend` 里出现了没有归类的方法：{unclassified:?}\n\
         请把它加进 tests/svn_write_guard.rs 的 WRITE_METHODS 或 READ_METHODS。\n\
         写方法还要在方法体第一行加 `assert_not_syncing(&self.root)?;`（spec §5.1）。"
    );

    let vanished: Vec<&String> = classified.difference(&actual).collect();
    assert!(
        vanished.is_empty(),
        "分类表里这些方法在 core/src/vcs/svn.rs 里已经不存在了：{vanished:?}\n\
         表过期了会让下面两条断言悄悄失去覆盖，请同步删掉。"
    );
}

#[test]
fn every_write_method_checks_the_sync_lock() {
    let src = svn_backend_src();

    let missing: Vec<&str> = WRITE_METHODS
        .iter()
        .copied()
        .filter(|m| !method_body(&src, m).contains("assert_not_syncing"))
        .collect();

    assert!(
        missing.is_empty(),
        "以下写方法没有检查同步锁，同步跑到一半会被它们从中间插进来：\n  {}\n\
         在方法体第一行加 `assert_not_syncing(&self.root)?;`。",
        missing.join("\n  ")
    );
}

#[test]
fn the_guard_runs_before_the_delegation_not_after() {
    // 只断言「方法体里出现了这个字符串」的话，守卫写在委托**之后**也能通过——
    // 那时活儿已经干完了，守卫等于没有。只有 `stage` 有行为测试兜底，
    // 其余 11 个靠这一条。
    let src = svn_backend_src();
    for m in WRITE_METHODS {
        let body = method_body(&src, m);
        let guard = body
            .find("assert_not_syncing")
            .unwrap_or_else(|| panic!("`{m}` 没有守卫"));
        let delegate = body
            .find("self.git.")
            .unwrap_or_else(|| panic!("`{m}` 找不到对 GitBackend 的委托"));
        assert!(
            guard < delegate,
            "`{m}` 的守卫写在委托之后了——那时活儿已经干完，守卫等于没有"
        );
    }
}

#[test]
fn read_methods_are_not_guarded() {
    // 反向约束，同样重要：spec §5.1 要求「读操作不阻塞」。给读方法也加上守卫的话，
    // 同步期间界面会整个瞎掉——而那恰恰是最需要显示状态的时候。
    let src = svn_backend_src();

    for m in READ_METHODS {
        assert!(
            !method_body(&src, m).contains("assert_not_syncing"),
            "读方法 `{m}` 不该有同步锁守卫：同步期间读必须照常可用（spec §5.1）"
        );
    }
}

/// 绕开 `trait Vcs`、但在 SVN 混合仓库上**可达且会写**的 Tauri 命令。
///
/// 2026-09-25 独立 review 抓到的缺口。`vcs/mod.rs` 的注释说有一批命令「仍然直连
/// `run_git`」，靠「界面不渲染入口」挡着——但这三条不在那个范围里：
///
/// | 命令 | 它干什么 | 为什么可达 |
/// |---|---|---|
/// | `commit_ops::revert`（引擎，`ops::revert` 转发过去） | `git revert --no-edit`，移动 HEAD + 重写工作目录 | `commitActions.ts` 的能力过滤只关掉 `new-tag`/`cherry-pick`/`save-patch`，revert 走 `?? true` |
/// | `svn::svn_rebuild_baseline` | 移动 `svn/base` 指针 | 失同步横幅上的按钮 |
/// | `svn::svn_migrate_eol` | 同上 | 行尾迁移横幅上的按钮 |
///
/// `svn_init_hybrid` **不在**此列：它只在 `SvnUninitialized` 上跑，那种目录里
/// 还没有 `.git`，也就不可能有锁。
///
/// 后两条后来从「看一眼锁」升级成「全程持锁」（拿锁本身就包含了「有人持有就拒绝」），
/// 挪到下面 `commands_moving_the_baseline_hold_the_lock_throughout` 去守。
const GUARDED_COMMANDS: &[(&str, &str)] = &[("../core/src/engine/commit_ops.rs", "revert")];

/// 移动 `svn/base` 的两条命令：**全程**持同步锁，而不只是开头看一眼（PR #49 Codex review #3）。
///
/// 只看一眼的话，检查之后、移动基线之前开始的一次同步会收起 WIP、写 journal，
/// 然后被移走的基线挡在半路。行为上「持锁期间同步被拒」由
/// `svn_baseline_guard.rs::a_sync_cannot_start_while_the_baseline_is_being_moved` 守着；
/// 这里守的是两条命令真的走了那个持锁的入口，而且在干活之前。
#[test]
fn commands_moving_the_baseline_hold_the_lock_throughout() {
    let src = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands/svn.rs"))
        .unwrap();
    for (func, engine_fn) in [
        ("svn_rebuild_baseline", "rebuild_or_recover_baseline("),
        ("svn_migrate_eol", "migrate_eol("),
    ] {
        let body = fn_body(&src, func);
        let hold = body
            .find("hold_for_baseline_move(")
            .unwrap_or_else(|| panic!("`{func}` 没有全程持锁"));
        let work = body
            .rfind(engine_fn)
            .unwrap_or_else(|| panic!("`{func}` 没有调 `{engine_fn}`"));
        assert!(hold < work, "`{func}` 拿锁写在干活之后");
        // 锁必须绑到一个活到函数结束的名字上。`let _ = …` 与裸语句 `hold_for_baseline_move(..)?;`
        // 都会当场放掉它——后者编译器另有 `#[must_use]` 告警，这里不靠告警
        let line = body
            .lines()
            .find(|l| l.contains("hold_for_baseline_move("))
            .unwrap();
        let binding = line
            .trim()
            .strip_prefix("let ")
            .and_then(|rest| rest.split_once(" = "))
            .map(|(name, _)| name.trim());
        assert!(
            matches!(binding, Some(name) if name != "_"),
            "`{func}`：锁没有绑到名字上，当场就放掉了：`{}`",
            line.trim()
        );
    }
    let helper = fn_body(&src, "hold_for_baseline_move");
    let acquire = helper.find("svn_lock::acquire").expect("没有拿锁");
    let recheck = helper
        .rfind("refuse_while_unfinished(")
        .expect("没有查未收尾的同步");
    assert!(
        acquire < recheck,
        "拿到锁之后要再查一次 journal：查与拿之间可能刚有一次同步停在了冲突上"
    );
}

/// 不走 `trait Vcs`、也不调 `require_capability`、但**可以**在 SVN 混合仓库上跑的命令。
/// 每一条写明理由；新加的命令不在这里又没守卫，下面的测试就红（第 69 条）。
const NOT_GIT_ONLY: &[(&str, &str, &str)] = &[
    (
        "remote.rs",
        "cancel_remote_ops",
        "不碰仓库，只给本进程里正在跑的远程命令置停止标志；SVN 仓库上没有登记的命令，返回 0",
    ),
    ("ops.rs", "branch_delete_info", "只读：删除对话框要先问"),
    (
        "ops.rs",
        "discard_plan",
        "只读：丢弃确认框要先问；真正丢弃走 trait Vcs，护栏在那里",
    ),
    (
        "ops.rs",
        "check_remote_deletable",
        "只读护栏，删远程之前的预检",
    ),
    ("ops.rs", "prefetch_remote_default", "只读，失败不报"),
    (
        "ops.rs",
        "prefetch_remote_default_for_ref",
        "只读，失败不报",
    ),
    (
        "ops.rs",
        "revert",
        "SVN 模式下可用（见 GUARDED_COMMANDS），自己查同步锁",
    ),
    (
        "worktree.rs",
        "read_worktrees_cmd",
        "只读：打开仓库时无条件读一次",
    ),
    ("conflict.rs", "read_conflicts", "只读"),
    (
        "conflict.rs",
        "resolve_delete_modify",
        "SVN 模式下合并冲突照样会有，二选一是 index 操作",
    ),
    (
        "conflict.rs",
        "resolve_take_side",
        "同 resolve_delete_modify：index 操作，engine 层自己查同步锁",
    ),
    (
        "conflict.rs",
        "continue_operation",
        "engine 层自己查同步锁，SVN 流程没收尾时也拒绝",
    ),
    (
        "conflict.rs",
        "abort_operation",
        "engine 层自己查同步锁，SVN 流程没收尾时也拒绝",
    ),
    ("conflict.rs", "check_merge_drivers", "只读"),
    // 整个文件放行：这些命令不碰 git 写操作
    ("app_settings.rs", "*", "应用设置，不碰仓库"),
    (
        "attention.rs",
        "*",
        "任务栏与托盘上的提醒，只动窗口，不碰仓库",
    ),
    ("session.rs", "*", "会话文件，不碰仓库"),
    ("custom.rs", "*", "用户自己配的外部命令，按用户的意思跑"),
    ("external.rs", "*", "拉起外部 diff / merge 工具，只导出文件"),
    ("diff.rs", "*", "只读"),
    ("graph.rs", "*", "只读"),
    ("tree.rs", "*", "只读"),
    (
        "history.rs",
        "*",
        "只读：文件历史 / Blame / 单文件 diff，混合仓库看的是 git 这边的历史",
    ),
    ("repo.rs", "*", "只读：打开仓库、读能力"),
    (
        "search.rs",
        "*",
        "只读：提交图按路径搜索读改动文件；SVN 那两条只写 .git 里的路径缓存",
    ),
    ("watch.rs", "*", "文件监听，不写仓库"),
    ("perf.rs", "*", "性能记录：只往日志目录写记录文件，不碰仓库"),
    (
        "pr.rs",
        "*",
        "只读；SVN 后端不声明 pullRequests，前端也不发",
    ),
];

/// 从命令文件搬进引擎的 git 专属操作：能力检查也在引擎里，命令层只转发（GPUI 迁移阶段 3）。
/// 两个前端都直接调这些函数，所以每个公开函数都要自己拦。
const GUARDED_ENGINE_MODULES: &[&str] = &["remote", "remote_branch", "commit_ops", "worktree_ops"];

/// 上面那些模块里不拦的公开函数，每一条写明理由。
const ENGINE_NOT_GIT_ONLY: &[(&str, &str, &str)] = &[
    (
        "commit_ops",
        "revert",
        "SVN 模式下可用（见 GUARDED_COMMANDS），自己查同步锁",
    ),
    (
        "worktree_ops",
        "prune_trash_background",
        "启动时清理本应用自己的回收站目录；只用 git 只读地问主仓库在哪，不改仓库",
    ),
];

fn engine_src(module: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("core/src/engine/{module}.rs"));
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("读不到 {module}.rs: {e}"))
}

/// 命令体是不是转发给了引擎里一个自己带能力检查的函数。
fn forwards_to_guarded_engine_fn(body: &str) -> bool {
    GUARDED_ENGINE_MODULES.iter().any(|module| {
        body.match_indices(&format!("{module}::")).any(|(i, m)| {
            // `remote::` 不能匹配到 `git_remote::` 的后半截
            let own_name = !body[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_');
            let name: String = body[i + m.len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            own_name
                && !name.is_empty()
                && engine_src(module).contains(&format!("pub fn {name}("))
                && fn_body(&engine_src(module), &name).contains("require_capability(")
        })
    })
}

#[test]
fn every_public_function_in_the_moved_engine_modules_guards_itself() {
    for module in GUARDED_ENGINE_MODULES {
        let src = engine_src(module);
        let names: Vec<String> = ["\npub fn ", "\npub async fn "]
            .iter()
            .flat_map(|prefix| src.match_indices(prefix))
            .map(|(i, m)| {
                src[i + m.len()..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect()
            })
            .collect();
        assert!(!names.is_empty(), "{module}.rs 里一个公开函数都没扫到");
        for name in names {
            let guarded = fn_body(&src, &name).contains("require_capability(");
            let allowed = ENGINE_NOT_GIT_ONLY
                .iter()
                .any(|(m, n, _)| m == module && *n == name);
            assert!(
                guarded != allowed,
                "`{module}::{name}`：要么第一行调 `require_capability`，要么写进 \
                 ENGINE_NOT_GIT_ONLY 并说明理由，不能都没有或都有"
            );
        }
    }
}

/// SVN 自己的命令，不在这道检查里：它们只对混合仓库有意义，各自查仓库类型与同步锁。
const SVN_COMMAND_FILES: &[&str] = &["svn.rs", "svn_sync.rs", "mod.rs"];

/// 第 69 条：git 专属写命令原来只靠前端藏入口，漏过两次。分类必须穷尽，理由同文件头。
#[test]
fn every_command_outside_the_vcs_trait_is_classified() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands");
    let mut unclassified = Vec::new();
    // 扫整个 commands/ 目录：只扫几个文件的话，别处新加的 git 专属写命令抓不到（PR 115 review）
    let mut files: Vec<String> = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|f| f.ends_with(".rs") && !SVN_COMMAND_FILES.contains(&f.as_str()))
        .collect();
    files.sort();
    assert!(files.iter().any(|f| f == "ops.rs"), "commands/ 目录没读对");
    for file in &files {
        let file = file.as_str();
        let src = fs::read_to_string(root.join(file)).unwrap();
        for (i, _) in src.match_indices("#[tauri::command") {
            let after = &src[i..];
            // 认 `fn `，不认 `pub fn `：`pub async fn` 会被跳过，下一个命令被重复检查
            let sig = after.find("fn ").expect("命令属性后面没有函数") + "fn ".len();
            let name: String = after[sig..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let body = fn_body(&src, &name);
            let through_trait = body.contains("backend_for(");
            let guarded =
                body.contains("require_capability(") || forwards_to_guarded_engine_fn(body);
            let allowed = NOT_GIT_ONLY
                .iter()
                .any(|(f, n, _)| *f == file && (*n == name || *n == "*"));
            assert!(
                !(allowed && guarded),
                "`{file}::{name}` 加了守卫却还在放行表里，从表里删掉"
            );
            if !(through_trait || guarded || allowed) {
                unclassified.push(format!("{file}::{name}"));
            }
        }
    }
    assert!(
        unclassified.is_empty(),
        "这些命令不走 trait Vcs，也没有 `require_capability`：{unclassified:?}。\
         git 专属的写命令在第一行调 `crate::vcs::require_capability`；\
         确实能在 SVN 混合仓库上跑的，加进 NOT_GIT_ONLY 并写明理由。"
    );
}

#[test]
fn write_commands_outside_the_vcs_trait_are_guarded_too() {
    for (file, func) in GUARDED_COMMANDS {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
        let src = fs::read_to_string(&path).unwrap_or_else(|e| panic!("读不到 {file}: {e}"));
        let sig = format!("pub fn {func}(");
        let start = src
            .find(&sig)
            .unwrap_or_else(|| panic!("{file} 里找不到 `{func}`——改名了？"));
        let rest = &src[start + sig.len()..];
        let end = rest.find("\npub fn ").unwrap_or(rest.len());
        assert!(
            rest[..end].contains("assert_not_syncing"),
            "`{file}::{func}` 会写仓库但没有检查同步锁。\
             它不走 `trait Vcs`，所以 vcs/svn.rs 上的守卫拦不到它（spec §5.1）。"
        );
    }
}

/// 三个会写仓库的同步命令：必须挂起 watcher（spec §5.2），且它们调用的 engine 入口
/// 必须拿锁（spec §5.1）。行为上的「拿不到锁就拒绝」由 `svn_sync_in.rs` 的
/// `a_second_sync_while_one_is_running_is_refused` 守着；这里守的是接线。
#[test]
fn sync_commands_suspend_the_watcher_and_their_engine_entries_take_the_lock() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let cmd = fs::read_to_string(root.join("commands/svn_sync.rs")).unwrap();
    for (func, engine_fn) in [
        ("svn_sync_in", "run_sync_in"),
        ("svn_sync_continue", "continue_sync"),
        ("svn_sync_abort", "abort_sync"),
    ] {
        let body = fn_body(&cmd, func);
        assert!(
            body.contains("with_watch_suspended("),
            "`{func}` 没有挂起 watcher"
        );
        assert!(body.contains(engine_fn), "`{func}` 没有调 `{engine_fn}`");
    }
    // 引擎在 jkk-core 里（core/src/）
    let eng = fs::read_to_string(root.join("../core/src/engine/svn_sync_in.rs")).unwrap();
    assert!(fn_body(&eng, "run_sync_in").contains("svn_lock::acquire"));
    assert!(fn_body(&eng, "continue_sync").contains("take_over("));
    assert!(fn_body(&eng, "abort_sync").contains("take_over("));
    assert!(fn_body(&eng, "take_over").contains("svn_lock::acquire"));
    // 锁内重读之后核对是不是同一条记录（第 75 号 issue）；判定本身的单测在 `svn_sync_in` 里
    assert!(fn_body(&eng, "take_over").contains("same_record("));
}

/// 三个会写的交付命令都挂起 watcher 并在结束后补发 repo-changed（spec §5.2），
/// 引擎入口都在锁内（Phase 3a）。
#[test]
fn delivery_commands_run_with_the_watcher_suspended() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let cmd = fs::read_to_string(root.join("commands/svn_sync.rs")).unwrap();
    for (func, engine_fn) in [
        ("svn_sync_out", "run_sync_out"),
        ("svn_sync_out_continue", "continue_sync_out"),
        ("svn_sync_out_abort", "abort_sync_out"),
    ] {
        let body = fn_body(&cmd, func);
        assert!(
            body.contains("with_watch_suspended("),
            "`{func}` 没有挂起 watcher"
        );
        assert!(body.contains(engine_fn), "`{func}` 没有调 `{engine_fn}`");
    }
    let eng = fs::read_to_string(root.join("../core/src/engine/svn_sync_out.rs")).unwrap();
    assert!(fn_body(&eng, "run_sync_out_probed").contains("svn_lock::acquire"));
    assert!(fn_body(&eng, "continue_sync_out").contains("take_over("));
    assert!(fn_body(&eng, "abort_sync_out").contains("take_over("));
    assert!(fn_body(&eng, "take_over").contains("svn_lock::acquire"));
}

/// GPUI 没有命令层，直接调引擎：能力检查全靠引擎函数自己做。绕过它们去调没有检查的底层函数，
/// 或者自己跑 git，SVN 混合仓库就拦不住了。
#[test]
fn the_gpui_frontend_only_uses_engine_functions_that_guard_themselves() {
    const BYPASS: &[&str] = &[
        "push_delete(",
        "check_deletable_on_remote(",
        "git_cli",
        "run_git",
        "GitBackend",
        "Command::new(",
    ];
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gpui/app/src");
    let mut scanned = Vec::new();
    for entry in fs::read_dir(&root).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if !name.ends_with(".rs") || name.ends_with("_tests.rs") || name == "test_repo.rs" {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        for word in BYPASS {
            assert!(!src.contains(word), "gpui/app/src/{name} 用了 `{word}`");
        }
        scanned.push(name);
    }
    assert!(scanned.iter().any(|f| f == "ops.rs"), "目录没读对");
}

/// `fn <name>(` 到下一个顶层 `fn` / `pub fn` 之间的源码。依赖 rustfmt 的格式。
fn fn_body<'a>(src: &'a str, name: &str) -> &'a str {
    let start = src
        .find(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("找不到 `fn {name}(`——改名了？"));
    let rest = &src[start + 1..];
    // `async fn` 也要算边界：否则它前面那个命令的函数体会一直延伸进它，把它的
    // `require_capability` 算到前一个命令头上
    let end = [
        rest.find("\npub fn "),
        rest.find("\nfn "),
        rest.find("\npub(crate) fn "),
        rest.find("\npub async fn "),
        rest.find("\nasync fn "),
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(rest.len());
    &rest[..end]
}
