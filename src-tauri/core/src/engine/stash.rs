use crate::engine::git_cli::run_git;
use crate::engine::svn_sync_stash::{dropped_oid, untracked_clashes, with_same_files_lifted};
use crate::error::{GitError, Result};
use git2::Repository;
use serde::Serialize;

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StashEntry {
    /// stash@{N} 里的 N。0 是最新的一条。
    pub index: usize,
    pub message: String,
    /// stash 本身就是一个提交，前端拿它复用现成的 `commit:<hash>` diff scope。
    pub hash: String,
    pub author: String,
    /// 提交时间，Unix 秒。
    pub time: i64,
    /// 父提交。stash 是个 merge 提交，第一父是 stash 时所在的那个提交。
    pub parents: Vec<String>,
}

/// 列出所有 stash，最新的在前。
///
/// 除了索引和信息，还要带上作者/时间/父提交：stash 提交不被任何分支引用，
/// 不会出现在 `load_graph` 的输出里，详情面板只能靠这里给的元数据渲染。
pub fn list(path: &str) -> Result<Vec<StashEntry>> {
    // stash_foreach 需要可变借用，所以先把 oid 收集出来，再逐个查提交
    let mut repo = Repository::open(path)?;
    let mut raw = Vec::new();
    repo.stash_foreach(|index, message, oid| {
        raw.push((index, message.to_string(), *oid));
        true
    })?;

    let mut entries = Vec::with_capacity(raw.len());
    for (index, message, oid) in raw {
        let commit = repo.find_commit(oid)?;
        entries.push(StashEntry {
            index,
            message,
            hash: oid.to_string(),
            author: commit.author().name().unwrap_or("").to_string(),
            time: commit.time().seconds(),
            parents: commit.parent_ids().map(|p| p.to_string()).collect(),
        });
    }
    Ok(entries)
}

/// 把当前改动压进 stash。
///
/// 写入走 git CLI 而不是 git2：`Repository::stash_save` 的语义与 CLI 的
/// `stash push` 在未跟踪文件、pathspec 上有出入，而工具栏 Stash 要的正是 CLI 的 `-u`。
pub fn push(path: &str, message: Option<&str>, include_untracked: bool) -> Result<()> {
    let mut args: Vec<&str> = vec!["stash", "push"];
    // 工具栏的普通 Stash 带 `-u`，按住 Ctrl 的「Stash tracked」不带（第 99 号 issue）
    if include_untracked {
        args.push("-u");
    }
    if let Some(msg) = message {
        args.push("-m");
        args.push(msg);
    }
    run_git(path, &args)?;
    Ok(())
}

/// 应用第 index 条 stash，保留该条目。
pub fn apply(path: &str, index: usize) -> Result<()> {
    guard_untracked(path, index, || {
        run_git(path, &["stash", "apply", &format!("stash@{{{index}}}")]).map(|_| ())
    })
}

/// 应用第 index 条 stash 并删除它。
pub fn pop(path: &str, index: usize) -> Result<()> {
    guard_untracked(path, index, || {
        run_git(path, &["stash", "pop", &format!("stash@{{{index}}}")]).map(|_| ())
    })
}

/// 报错里最多列几个撞名的路径，多出来的只给个数。
const MAX_LISTED_COLLISIONS: usize = 5;

/// stash 里的新增文件在磁盘上已经有同名的了，就**在 apply 之前**拦下，一个字节都不动。
///
/// 不能交给 git 自己报错：撞名时它先把已跟踪的改动写上去，再在未跟踪的文件上失败、退出 1、
/// 条目留着（2026-11-16 实测 git 2.51，与 `svn_sync_stash` 2026-09-25 的记录一致）。半套 apply 之后
/// 移走同名文件再 pop 一次，又会撞上自己刚写下的已跟踪改动（`Your local changes ... would be
/// overwritten`）。工具栏 Stash 默认带 `-u` 之后这种 stash 成了常态，所以每次 apply / pop 都先查。
///
/// 撞名判定与同步流程共用（`svn_sync_stash::untracked_clashes`）：stash、HEAD、磁盘三处是同一个
/// blob 的不算撞名（混合仓库里同事新增的文件经跟进回到磁盘，计划 A17），先拿掉再让 apply 写回。
///
/// 检查与执行之间别的进程又压了一条 stash 时，`stash@{index}` 会指向另一条：git 的 pop 只认
/// reflog 里的条目，不能改用 OID 钉死。窗口只有一次 git 调用那么长，且 git 自己撞名时照样报错。
fn guard_untracked(path: &str, index: usize, run: impl FnOnce() -> Result<()>) -> Result<()> {
    let Some(untracked) = untracked_parent(path, index)? else {
        return run();
    };
    let clashes = untracked_clashes(path, &untracked)?;
    if clashes.collisions.is_empty() {
        return with_same_files_lifted(path, &clashes.same_file, run);
    }
    let collisions = clashes.collisions;
    let mut listed = collisions
        .iter()
        .take(MAX_LISTED_COLLISIONS)
        .cloned()
        .collect::<Vec<_>>()
        .join("、");
    if collisions.len() > MAX_LISTED_COLLISIONS {
        listed.push_str(&format!(" 等 {} 个", collisions.len()));
    }
    Err(GitError::new(
        "stash_untracked_exists",
        format!(
            "这条 stash 里的新增文件，工作区里已经有同名的了：{listed}。\
             git 碰到这种情况会只恢复一半，所以这次什么都没动，stash 也还在。\
             把这些文件改名、移走或删掉之后再试一次。"
        ),
    ))
}

/// 第 index 条 stash 的未跟踪树（第三个父提交）的 OID。只有带 `-u` 的 stash 才有，没有就是 `None`。
fn untracked_parent(path: &str, index: usize) -> Result<Option<String>> {
    let repo = Repository::open(path)?;
    let stash = repo
        .revparse_single(&format!("stash@{{{index}}}"))?
        .peel_to_commit()?;
    if stash.parent_count() < 3 {
        return Ok(None);
    }
    Ok(Some(stash.parent_id(2)?.to_string()))
}

/// 删除第 index 条 stash，不应用。
///
/// 函数名 `drop_entry` 而不是 `drop`：后者与 `Drop::drop` 同名，clippy 的
/// `should_implement_trait` 会报，而 `AGENTS.md` §7.3 禁止用 `#[allow]` 掩盖。
///
/// `oid` 是用户点的那一条。`git stash drop` 只认序号，而界面上的列表可能过期（连点两次、外部刚压了
/// 一条），所以先核对那个位置上还是不是它，不是就拒绝（PR 266 独立 review 第 1 条）。核对与删除
/// 之间仍有一次 git 调用的缝：删完再按 git 报出的 OID 认一次，删错了就放回去。
pub fn drop_entry(path: &str, index: usize, oid: &str) -> Result<()> {
    let entry = format!("stash@{{{index}}}");
    let current = Repository::open(path)?
        .revparse_single(&entry)
        .map(|o| o.id().to_string());
    if !current.is_ok_and(|c| c == oid) {
        return Err(GitError::new(
            "stash_changed",
            "stash 列表已经变了，这个位置上不是你点的那一条，所以什么都没删。请按刷新后的列表再操作。",
        ));
    }
    let out = run_git(path, &["stash", "drop", &entry])?;
    match dropped_oid(&out) {
        Some(other) if other != oid => Err(put_back(path, &other)),
        _ => Ok(()),
    }
}

/// 删错的那条放回去，返回给用户的报错。放回失败要给出 OID：它已经不在列表里了，别处看不到。
fn put_back(path: &str, other: &str) -> GitError {
    let raced = "删除的瞬间 stash 列表被外部改动了，删掉的是另一条";
    let message = match store(path, other, "jkk：误删后放回") {
        Ok(()) => format!("{raced}，已经把它（{other}）放回列表最上面。请按刷新后的列表再操作。"),
        Err(e) => format!(
            "{raced}，放回去也失败了。请在仓库目录下运行 `git stash store {other}` 放回。git 原话：{}",
            e.message.trim()
        ),
    };
    GitError::new("stash_changed", message)
}

/// 把一条删掉的 stash 放回列表最上面（删除后的「撤销」，计划 2026-12-22-ui-feedback Task 5）。
///
/// `git stash drop` 只删 reflog 里那一行，stash 提交本身还在对象库里，直到 gc 清掉不可达对象；
/// `git stash store -m <说明> <oid>` 把它按原说明重新登记。放回后它是 `stash@{0}`，不回到原来
/// 的位置：stash 的序号就是 reflog 的顺序，插不回中间。
///
/// `oid` 只收完整的十六进制对象名（SHA-1 40 位 / SHA-256 64 位）：它直接进 git 的参数，
/// 以 `-` 开头的值会被当成选项。不是 stash 形状的提交（不是 merge）git 会拒绝，原样报错。
pub fn store(path: &str, oid: &str, message: &str) -> Result<()> {
    let hex = oid.len() == 40 || oid.len() == 64;
    if !hex || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(GitError::new(
            "stash_store_bad_oid",
            format!("要放回的 stash 对象名不对：{oid}"),
        ));
    }
    // 空说明换成固定的一句：说明为空的 stash 会让 `list` 里 libgit2 的 `stash_foreach` 崩溃
    // （Linux 实测 SIGSEGV，2026-12-22），放回去之后整个 stash 列表都读不出来
    let message = if message.trim().is_empty() {
        EMPTY_STORE_MESSAGE
    } else {
        message
    };
    run_git(path, &["stash", "store", "-m", message, oid])?;
    Ok(())
}

/// `store` 收到空说明时用的说明。
pub const EMPTY_STORE_MESSAGE: &str = "jkk：撤销删除后放回";
