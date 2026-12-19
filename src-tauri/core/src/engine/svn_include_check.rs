//! 纳入集合核对：证明「git 实际跟踪的集合 == 配置声明的集合」。
//!
//! 这是一条**行为断言**，不是针对某一种成因写的特判。它同时覆盖：
//! 工作树里的 `.gitignore` 盖掉了我们的再入规则（spec §6.3.1）、
//! `core.excludesFile`、用户手工改过的 `.git/info/exclude`、规则生成器自己的 bug。
//!
//! 与 §6.8 的基线体检**互不替代**：体检证明「磁盘 == 服务器」，这条证明
//! 「git 跟踪的集合 == 配置声明的集合」（spec §15 第 20 条）。

use crate::engine::svn_baseline::TempIndex;
use crate::engine::svn_dirty::Fix;
use crate::engine::svn_gitignore::{display_path, is_versioned, query_verdicts, GitCtx};
use crate::engine::svn_nested::NestedGit;
use crate::engine::svn_scope::WScope;
use crate::error::{GitError, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// 白名单条目归一成「仓库内相对路径、正斜杠、无尾斜杠」。
pub(crate) fn normalize_roots(whitelist: &[String]) -> Vec<String> {
    whitelist
        .iter()
        .map(|w| w.replace('\\', "/").trim_end_matches('/').to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

/// 按配置遍历磁盘算出**期望**被 git 跟踪的文件集合（W-file，spec §6.3.2）。
///
/// 路径统一为仓库内相对路径 + 正斜杠，与 `git ls-files` 的输出形式对齐。
pub fn expected_set(
    repo_root: &str,
    whitelist: &[String],
    extensions: &[String],
) -> Result<BTreeSet<String>> {
    expected_set_folded(repo_root, whitelist, extensions, ignore_case(repo_root))
}

/// [`expected_set`] 的本体，扩展名是否忽略大小写由调用方给。
///
/// 建库向导第 2 步还没有 `.git`，[`ignore_case`] 在工作副本里问不到 git 的判断——
/// 那时由探针 git 目录给出（`svn_gitignore::detect_conflicts`），必须与建库后的真仓库
/// 一致，否则第 2 步看到的清单与建库时拦下的不同。
pub(crate) fn expected_set_folded(
    repo_root: &str,
    whitelist: &[String],
    extensions: &[String],
    fold: bool,
) -> Result<BTreeSet<String>> {
    let started = crate::engine::perf::enabled().then(crate::engine::perf::now_ms);
    let mut stats = WalkStats::default();
    let out = expected_set_walk(repo_root, whitelist, extensions, fold, &mut stats);
    // 失败也记一条（`ok = false`）再往上抛，记录里才看得出是哪一步出的错
    if let Some(ts) = started {
        let mut rec = crate::engine::perf::Record::rust("inproc", "纳入集合核对：遍历磁盘");
        rec.ts = ts;
        rec.dur = crate::engine::perf::now_ms() - ts;
        rec.ok = out.is_ok();
        rec.meta.insert("dirs".into(), stats.dirs.into());
        rec.meta.insert("files".into(), stats.files.into());
        rec.meta.insert("reparse".into(), stats.reparse.into());
        if let Ok(set) = &out {
            rec.meta.insert("matched".into(), set.len().into());
        }
        crate::engine::perf::record(&rec);
    }
    out
}

/// 一次遍历的规模，只给性能记录用。
#[derive(Default)]
struct WalkStats {
    /// 走进去的目录（含白名单根）。
    dirs: usize,
    /// 按文件处理的条目（含扩展名不匹配的）。
    files: usize,
    /// 遇到的 name-surrogate reparse point（junction、符号链接），它们走慢路径。
    reparse: usize,
}

fn expected_set_walk(
    repo_root: &str,
    whitelist: &[String],
    extensions: &[String],
    fold: bool,
    stats: &mut WalkStats,
) -> Result<BTreeSet<String>> {
    let root = Path::new(repo_root);
    let mut out = BTreeSet::new();
    for raw in whitelist {
        let entry = raw.replace('\\', "/");
        let clean = entry.trim_end_matches('/');
        if clean.is_empty() {
            continue;
        }
        let abs = root.join(clean);
        // 白名单条目在磁盘上不存在时**不报错**：本函数的定义就是「磁盘上现在有什么」。
        // 「配置指向了不存在的路径」是另一条独立的校验，属初始化向导（Phase 1b）。
        if abs.is_file() {
            // 单文件条目不过扩展名过滤，与 `svn_exclude` 的第 ③ 段一致
            out.insert(clean.to_string());
            continue;
        }
        if abs.is_dir() {
            let mut chain = vec![std::fs::canonicalize(&abs)?];
            stats.dirs += 1;
            walk(&abs, root, extensions, fold, &mut chain, &mut out, stats)?;
        }
    }
    Ok(out)
}

/// **服务器在 rN 上**白名单内的 W-file 集合——基线树该有的文件集合（spec §6.3.1）。
///
/// # 为什么不是「磁盘上的 W-file」
///
/// 初版写的是磁盘，因为那时每个录制入口都要求工作副本干净，两者恒等。§16.1 放松
/// 之后它们会分开，而基线的语义（§6.4）从头到尾说的都是**服务器**：
///
/// ```text
/// 服务器集合 = 磁盘 W-file  −  { 状态为 A / ? 的 }  +  { 状态为 D / ! 的 }
///                               服务器 rN 上还没有       磁盘上没有但服务器有
/// ```
///
/// **求法不走网络**，全部由本地的 `svn status` 推导。走网络的那条独立核对在
/// [`crate::engine::svn_server_set`]，它只出提示、不参与判定——两者不能互相顶替：
/// 这里挡的是「录错了哪些文件」，那里挡的是 `--set-depth=exclude` 这类磁盘上压根
/// 看不见的漏收。
///
/// 工作副本干净时 `fixes` 为空，退化成初版的「磁盘 W-file」，S7 / 恢复⑥ / D7a
/// 三个入口行为逐字不变。
///
/// # 「尊重 .gitignore」
///
/// 磁盘集合先按 [`WScope`] 去掉被工作树 `.gitignore` 排除的文件；`TakeBase` 补进来的
/// 路径同样过 [`WScope::filter`]。两步缺一步，期望集合就会与 `git add -A` 的实际行为分叉。
pub fn server_expected_set(
    repo_root: &str,
    scope: &WScope,
    fixes: &BTreeMap<String, Fix>,
) -> Result<BTreeSet<String>> {
    let mut set = expected_set(repo_root, scope.whitelist(), scope.extensions())?;
    scope.retain_not_ignored(&mut set)?;
    let take_base = scope.filter(
        fixes
            .iter()
            .filter(|(_, f)| **f == Fix::TakeBase)
            .map(|(p, _)| p.as_str()),
    )?;
    for (path, fix) in fixes {
        match fix {
            // 服务器 rN 上没有它。不在集合里时 `remove` 是 no-op——非 W-file
            // （比如一个未版本控制的 `.txt`）本来就不在磁盘集合里。
            Fix::Drop => {
                set.remove(path);
            }
            // 服务器上有。磁盘上还在的（`M` / `R` / `C`）本来就在集合里，
            // 这里真正补进来的是 `D` / `!` ——磁盘上已经没有、`expected_set`
            // 遍历磁盘时看不见的那些。
            //
            // **必须过 W-file 判据**：一个被删掉的 `Code/Notes.txt` 不该因为
            // 「服务器上有」就进基线树，它本来就不归 git 管。
            Fix::TakeBase => {
                if take_base.contains(path) {
                    set.insert(path.clone());
                }
            }
        }
    }
    Ok(set)
}

/// git 的忽略规则匹配是否大小写不敏感。
///
/// **读 git 自己的判断，而不是按平台猜。** Windows 上 `git init` 会把
/// `core.ignoreCase` 探测成 `true`，于是 `!/Code/**/*.cs` 连 `Loud.CS` 一起纳入；
/// 期望集合若死板地按大小写敏感算，就会在一个完全正常的仓库上把它报成
/// 「不该被跟踪却跟踪了」——**误报阻断**。同一台机器上仓库落在大小写敏感的卷、
/// 或用户显式设成 `false` 时，行为又反过来，所以只能问 git。
///
/// # 必须让 git 自己做布尔解析（`--bool`）
///
/// git 认的真值不止字面量 `true`。2026-09-14 实测 `git config --bool` 的归一化：
///
/// | 配置值 | `--get` 原样返回 | `--bool --get` |
/// |---|---|---|
/// | `1` / `yes` / `on` / `True` | 原样 | `true` |
/// | `0` / `no` / `off` / `false` | 原样 | `false` |
/// | 非法值（如 `banana`） | 原样 | exit 128，stdout 空 |
///
/// 原来这里只认字符串 `"true"`，于是 `core.ignoreCase=1` 时：git 照常把
/// `Code/Loud.CS` 纳入（实测 `ls-files` 列它），期望集合却按大小写敏感算、
/// 不含它 → 核对报「不该被跟踪、实际跟踪了」并硬阻断，而仓库完全正常。
///
/// 非法值落到 `false`：stdout 为空，与「键不存在」同一条路径。git 自己也会
/// 在别处对这个值报错，这里不必再造一种失败形态。
fn ignore_case(repo_root: &str) -> bool {
    crate::engine::git_read::ignore_case(repo_root)
}

fn matches_ext(path: &str, extensions: &[String], fold: bool) -> bool {
    if extensions.iter().any(|e| e == "*") {
        return true;
    }
    if fold {
        let lower = path.to_lowercase();
        return extensions
            .iter()
            .any(|e| lower.ends_with(&e.to_lowercase()));
    }
    extensions.iter().any(|e| path.ends_with(e.as_str()))
}

/// 递归遍历 `dir`，把符合扩展名的文件按仓库内相对路径收进 `out`。
///
/// # reparse point（Windows 的 junction 与符号链接）
///
/// **跟随它们，与 git 对齐。** 2026-09-13 实测：`Code/Mirror` 是一条指向仓库外
/// 目录的 junction 时，`git ls-files --others --exclude-standard -- Code/` 会列出
/// `Code/Mirror/Linked.cs` ——git 把 junction 当普通目录走进去了。所以这里也必须
/// 走进去；把它当成「一个文件」反而会让期望集合少一批文件、在一个正常仓库上误报。
///
/// （这与「git 把**符号链接**记成 blob、不递归」那条常识不矛盾：那条对
/// `core.symlinks=true` 下的真符号链接成立，而 Windows 上该项默认是 `false`，
/// junction 走的也不是那条路径。）
///
/// # 环
///
/// `chain` 是当前**祖先链**的规范路径。junction 指回自己的祖先时递归没有出口，
/// 栈溢出会让 Rust 直接 abort——在 Tauri 里就是整个应用凭空消失，连错误横幅都
/// 来不及显示（2026-09-13 独立 review 指出）。`canonicalize` 在 Windows 上会解开
/// reparse point，于是 `Code/Loop` 与 `Code` 得到同一个规范路径，环一眼就能看出来。
///
///
/// 只查祖先链、不做全局已访问集合：两条 junction 指向同一个目标是合法的，
/// git 会把两边的内容都列出来，全局去重会与它分叉。
///
/// 环存在时本函数与 git 仍会给出不同的集合（实测 git 会一路递归到 64 层才放弃，
/// 吐出一堆 `Code/Loop/Loop/…/Top.cs` 并打印 `could not open directory` 警告）。
/// 那种工作树本来就是坏的，**报一次集合不一致是正确行为**；这里要保证的只是
/// 「不崩」，不是「与一个自己都放弃了的遍历逐条对齐」。
///
/// # 快路径：普通目录不再额外查属性、不再 `canonicalize`
///
/// 2026-11-30 现场（ProjA 工作副本，4.7 万个文件、3900 个目录）这一遍要 4–9 秒，是录基线的关键
/// 路径：原来对每个条目调 `p.is_dir()`（再打开一次文件），对每个目录调 `canonicalize`（再打开一次、
/// 解析真实路径）。现在只用目录项自带的类型（`DirEntry::file_type`，Windows 上来自
/// `FindFirstFile` 的数据，含 reparse tag），分三种：
///
/// | 目录项类型 | 怎么走 |
/// |---|---|
/// | `is_dir()`：普通目录 | 规范路径 = 父目录的规范路径 + 目录项名字；查祖先链后递归 |
/// | `is_symlink()`：name-surrogate reparse point（junction、符号链接、卷挂载点） | 与原来相同：`is_dir()` 跟随、`canonicalize`、查祖先链 |
/// | 名字以 `.` 或空格结尾的目录（[`win32_strips`]） | 同上一行：短路径进不去它，原来靠 `is_dir()` 失败当文件 |
/// | 其余 | 按文件处理 |
///
/// 结果与原来逐条相同（`tests` 里留着原实现做对照）：
///
/// - 普通子目录的规范路径就是父目录的规范路径接上目录项里的真实名字。根是 `canonicalize` 出来的
///   （`\\?\` 起头），往下拼出来的与 `canonicalize` 逐字相同，所以两条路径比的是同一批路径。
/// - 两条路径都查祖先链：经过 junction 之后链不按深度单调，普通子目录也可能撞上链里已有的路径。
/// - 不带 name-surrogate 位的 reparse point（OneDrive 占位目录、重删）`file_type()` 报 `is_dir()`，
///   走快路径：它们不改变路径解析，规范路径就是自身（按标准库与 Windows 文档推断，没有 fixture 实测）。
fn walk(
    dir: &Path,
    root: &Path,
    extensions: &[String],
    fold: bool,
    chain: &mut Vec<std::path::PathBuf>,
    out: &mut BTreeSet<String>,
    stats: &mut WalkStats,
) -> Result<()> {
    for ent in std::fs::read_dir(dir)? {
        let ent = ent?;
        let name = ent.file_name();
        // `.svn` 与 `.git` 在任何深度都不参与——前者是 SVN 的工作副本数据库，
        // 被 git 跟踪之后一次 checkout 就能损坏一个正在使用的工作副本（spec §6.3）。
        if name.eq_ignore_ascii_case(".svn") || name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let p = ent.path();
        let ft = ent.file_type()?;
        let canon = if ft.is_dir() && !win32_strips(&name) {
            let parent = chain
                .last()
                .ok_or_else(|| GitError::new("include_set", "遍历的祖先链是空的，这不该发生"))?;
            let canon = parent.join(&name);
            // 普通目录也要查环：经过 junction 之后祖先链不再按深度单调，`J` → `a/b`、其下 `K` → `a`
            // 时，`J/K/b` 拼出来正是链里已有的 `a/b`（独立 review 第 1 条）。只在内存里比，省下的系统
            // 调用才是大头
            if chain.contains(&canon) {
                continue;
            }
            Some(canon)
        } else if ft.is_symlink() || ft.is_dir() {
            stats.reparse += usize::from(ft.is_symlink());
            // `is_dir()` 会**跟随** junction，这是对的——见上方 reparse point 的说明。
            // 环保护：`canonicalize` 在 Windows 上会解开 reparse point，于是
            // `Code/Loop`（指回 `Code` 的 junction）与 `Code` 得到同一个规范路径。
            // 只查**祖先链**而不是全局已访问集合：两条 junction 指向同一个目标是
            // 合法的，git 会把两边的内容都列出来，全局去重会与它分叉。
            if p.is_dir() {
                let canon = std::fs::canonicalize(&p)?;
                if chain.contains(&canon) {
                    continue;
                }
                Some(canon)
            } else {
                None
            }
        } else {
            None
        };
        match canon {
            Some(canon) => {
                stats.dirs += 1;
                chain.push(canon);
                walk(&p, root, extensions, fold, chain, out, stats)?;
                chain.pop();
            }
            None => {
                stats.files += 1;
                let rel = p
                    .strip_prefix(root)
                    .map_err(|_| GitError::new("include_set", "路径不在仓库内"))?
                    .to_string_lossy()
                    .replace('\\', "/");
                if matches_ext(&rel, extensions, fold) {
                    out.insert(rel);
                }
            }
        }
    }
    Ok(())
}

/// 名字以 `.` 或空格结尾：Win32 处理不带 `\\?\` 的路径时会去掉它们，`read_dir` / `is_dir()` 访问到的是
/// 另一个名字（不存在或是同名兄弟）。这种目录只有 `\\?\` 路径或 WSL 建得出来，交给原来的慢路径，
/// 结果才与原实现相同（`is_dir()` 失败时当文件）。
fn win32_strips(name: &std::ffi::OsStr) -> bool {
    cfg!(windows) && name.to_string_lossy().ends_with(['.', ' '])
}

/// 核对两个集合，不一致则阻断并指认裁决者。
///
/// # 实际集合来自调用方给的**候选索引**，不是这里现算的
///
/// spec §6.3.1：「核对与录制必须使用同一份候选索引」「不得核对一次后又重新
/// `git add` 另录一棵树」。所以本函数收一个已经 `add_all` 过的 [`TempIndex`]，
/// 核对完之后由调用方在**同一个** `idx` 上 `write_tree`。
///
/// 两次 `git add` 之间磁盘可能变了，于是核对通过的是 A、录进基线的是 B，而两者
/// 都不报错——这正是把索引当参数传进来而不是在函数里自建的理由。
///
/// # 这里曾经是一个「纯读模拟」，2026-09-14 删掉了
///
/// 1a 的实现用 `--cached ∪ --others --exclude-standard − --deleted` 三条只读
/// `ls-files` **模拟** `git add -A`，当时写明是对 spec 的偏离，理由是它连临时索引
/// 文件都不写。`TempIndex` 一到位，那个模拟就成了第二个会分叉的事实源——而 1a 的
/// 独立 review 已经证明「模拟 `git add -A`」很容易写错：最初只有前两条，
/// 漏掉的第三条会让「删了文件还没 stage」被误报成「不该被跟踪、实际跟踪了」。
/// 现在核对读的就是真索引，不存在等价性问题。
pub fn verify_include_set(
    repo_root: &str,
    idx: &TempIndex,
    scope: &WScope,
    fixes: &BTreeMap<String, Fix>,
) -> Result<()> {
    verify_include_set_listing(repo_root, idx, scope, fixes).map(|_listed| ())
}

/// 同 [`verify_include_set`]，通过时另外返回候选索引里的文件清单（就是核对用的那份
/// `git ls-files -z`）。
pub(crate) fn verify_include_set_listing(
    repo_root: &str,
    idx: &TempIndex,
    scope: &WScope,
    fixes: &BTreeMap<String, Fix>,
) -> Result<BTreeSet<String>> {
    let expected = server_expected_set(repo_root, scope, fixes)?;
    let actual = idx.ls_files(repo_root)?;
    if expected == actual {
        // 核对通过时把读到的清单交出去：跟进的录制拿它当基线树的文件清单用，不必再读一遍索引
        return Ok(actual);
    }
    let missing: Vec<String> = expected.difference(&actual).cloned().collect();
    let unexpected: Vec<String> = actual.difference(&expected).cloned().collect();
    Err(GitError::new(
        "include_set_mismatch",
        mismatch_report(
            repo_root,
            "git 实际跟踪的文件集合与配置声明的不一致。",
            &missing,
            &unexpected,
            // 最终核对在跟进、更新的 S7、交付的 D7a、建库、重建里都会跑，下一步各不相同，
            // 这里不替它们说
            "",
        ),
    ))
}

/// `git add` **之前**的只读预检：按当前的忽略规则，git 将要收进来的文件与配置
/// 声明的是否一致。
///
/// # 为什么需要它
///
/// [`verify_include_set`] 排在 `git add -A` 之后，而 `git add` 要把白名单里每个
/// 文件哈希压缩写进 `.git/objects`。2026-10-27 用户在真实 Unity 工程（扩展名 `*`）
/// 上等了约半小时才看到 `include_set_mismatch`，随后回退删掉整个 `.git`，下次重试
/// 又是半小时。这里只遍历目录（`ls-files -o`），一个对象都不写。
///
/// # 它不替代最终核对
///
/// 两道比的是同一件事，但这一道读的是「git 将会收什么」，最终那道读的是「git
/// 实际收了什么」。磁盘可能在两者之间变化，录进基线的只认后者。这一道只负责
/// **早点失败**。
///
/// # 两侧都要套用与录制相同的脏清单修正
///
/// 最终核对的期望集合按 svn 脏清单修正过（[`server_expected_set`]），实际集合也被
/// 录制改写过：`Fix::Drop` 的路径被 `remove_path` 摘掉，`Fix::TakeBase` 的路径被
/// `replace_blob` **强行**放进索引——不管忽略规则怎么说。这里必须逐项复刻，
/// 否则一个「被 `.gitignore` 挡住的 `?` / `M` 文件」会被预检挡下，而最终核对
/// 本来会放行——误报阻断（2026-10-28 review 指出，`svn_init` 有用例钉住）。
/// `touched` 必须与录制用的是同一个集合（[`crate::engine::svn_dirty::explained_paths`]）。
///
/// # 同步前的检查也走这里
///
/// `svn_sync_check::precheck_include_set`（更新 / 交付前）原来走真的 `git add`、不套修正，
/// 于是 SVN 忽略的编译产物（`obj/*.cs`）被工作树 `.gitignore` 挡住时被报成不一致，而录基线
/// 那道最终核对本来会放行（2026-11-25 用户现场）。现在它也调本函数，只换标题。
pub fn dry_run_include_set(
    repo_root: &str,
    scope: &WScope,
    fixes: &BTreeMap<String, Fix>,
    touched: &BTreeSet<String>,
    nested: &NestedGit,
) -> Result<()> {
    dry_run_include_set_titled(
        repo_root,
        "录制基线前预检没通过：按当前的忽略规则，git 将要收进来的文件与配置声明的不一致。\
         还没开始录制就停下了。",
        "",
        scope,
        fixes,
        touched,
        nested,
    )
}

/// 同 [`dry_run_include_set`]，报告的标题由调用方给：更新、交付前的检查停下时什么都没改动，
/// 不能说成「录制基线前」。
///
/// `versioned_tail`：挡住文件的 `.gitignore` 是 SVN 里的文件时，接在「不要改它们」后面的
/// 下一步。只有调用方知道此刻能做什么（更新前能改用 TortoiseSVN 更新；录制半路上不能），
/// 空串就不说。
pub(crate) fn dry_run_include_set_titled(
    repo_root: &str,
    headline: &str,
    versioned_tail: &str,
    scope: &WScope,
    fixes: &BTreeMap<String, Fix>,
    touched: &BTreeSet<String>,
    nested: &NestedGit,
) -> Result<()> {
    let expected = server_expected_set(repo_root, scope, fixes)?;
    let idx = TempIndex::empty(repo_root)?;
    // 与录制同一口径处理嵌套 git 仓库（`TempIndex::add_all_nested`）
    let mut actual = idx.ls_others_nested(repo_root, scope.whitelist(), nested)?;
    // 录制会把这些补进候选索引（`TempIndex::add_paths`），预言里也要有
    actual.extend(scope.hidden_tracked_on_disk()?);
    for (path, fix) in fixes {
        if !touched.contains(path) {
            continue;
        }
        match fix {
            Fix::TakeBase => {
                actual.insert(path.clone());
            }
            Fix::Drop => {
                actual.remove(path);
            }
        }
    }
    if expected == actual {
        return Ok(());
    }
    let missing: Vec<String> = expected.difference(&actual).cloned().collect();
    let unexpected: Vec<String> = actual.difference(&expected).cloned().collect();
    Err(GitError::new(
        "include_set_mismatch",
        mismatch_report(repo_root, headline, &missing, &unexpected, versioned_tail),
    ))
}

/// 每组列出的样例文件数。
const SAMPLES_PER_GROUP: usize = 3;
/// 最多展开的组数，其余合成一行。
const MAX_GROUPS: usize = 10;

/// 把两个方向的差异写成「按裁决规则分组」的报告。
///
/// # 为什么按规则分组，而不是逐个文件列
///
/// 原来是按字母序列前 20 个文件、每个后面跟一条规则。2026-10-27 用户在真实
/// Unity 工程上（扩展名 `*`）漏收了几百个 `.exe` / `.pyc`：前 20 条只覆盖了
/// 字母序最前的一小撮，「是哪几条规则、各挡了多少个」恰恰看不出来——而用户
/// 要动手改的正是那几条规则，不是那几百个文件。
///
/// 规则查询失败时**不阻止报告**：差异本身已经确定，规则只是帮用户定位的附加
/// 信息。查不到的路径落进「查不到裁决规则」，用户仍然看得到是哪些文件。
///
/// `versioned_tail` 见 [`dry_run_include_set_titled`]。
pub(crate) fn mismatch_report(
    repo_root: &str,
    headline: &str,
    missing: &[String],
    unexpected: &[String],
    versioned_tail: &str,
) -> String {
    let all: Vec<&str> = missing
        .iter()
        .chain(unexpected)
        .map(String::as_str)
        .collect();
    // 个别路径让 git fatal 时 `query_verdicts` 自己跳过续查；这里的 `Err` 只剩
    // 「连进程都起不来」——差异照样报，只是不带规则
    let verdicts = query_verdicts(&GitCtx::Repo(repo_root), &all).unwrap_or_else(|e| {
        log::warn!("批量查询裁决规则失败，报告里不带规则：{}", e.message);
        BTreeMap::new()
    });

    let mut msg = format!("{headline}\n");
    // 挡住了「应当被跟踪」文件的工作树 `.gitignore`（仓库相对路径），给末尾的建议用
    let mut blamed: BTreeSet<String> = BTreeSet::new();
    if !missing.is_empty() {
        msg.push_str(&format!(
            "\n应当被跟踪、实际没有：共 {} 个\n",
            missing.len()
        ));
        let groups = group_by(missing, |f| {
            if let Some(repo) = nested_repo(repo_root, f) {
                return format!(
                    "位于嵌套的 git 仓库 {repo} 里（git 只给它记一个子模块指针，不收里面的文件）"
                );
            }
            match verdicts.get(f) {
                Some(v) if v.ignores() => {
                    if v.in_worktree_gitignore() {
                        blamed.insert(v.source.replace('\\', "/"));
                    }
                    format!("被 {} 挡掉", v.describe(repo_root))
                }
                Some(v) if !v.pattern.is_empty() => {
                    format!(
                        "没有被忽略规则挡住（git 的裁决：{}），原因不明",
                        v.describe(repo_root)
                    )
                }
                Some(_) => "没有被忽略规则挡住（无匹配规则），原因不明".to_string(),
                None => "查不到裁决规则".to_string(),
            }
        });
        push_groups(&mut msg, groups);
    }
    if !unexpected.is_empty() {
        msg.push_str(&format!(
            "\n不该被跟踪、实际跟踪了：共 {} 个\n",
            unexpected.len()
        ));
        let groups = group_by(unexpected, |f| match verdicts.get(f) {
            // 子模块指针本身。里面的文件已经在「实际没有」那一侧点过名了
            _ if Path::new(repo_root).join(f).join(".git").exists() => {
                "是嵌套的 git 仓库（git 只给它记一个子模块指针）".to_string()
            }
            Some(v) if !v.pattern.is_empty() => format!("由 {} 纳入", v.describe(repo_root)),
            Some(_) => "没有匹配任何规则".to_string(),
            None => "查不到裁决规则".to_string(),
        });
        push_groups(&mut msg, groups);
    }
    if !blamed.is_empty() {
        msg.push_str(&gitignore_advice(repo_root, &blamed, versioned_tail));
    }
    // 纳入扩展名中途退出时配置、规则已经换了、基线没换，各处都在这里报。不指出来，没人会想到
    // 去打开那个框（独立 review 第 M3 条）
    if crate::engine::svn_extend::interrupted(repo_root) {
        msg.push_str(
            "\n\n上一次「纳入更多扩展名」没有收尾（.git 里留着 *.jkk-append.bak）。\
             打开「SVN ▾ → 纳入更多扩展名…」，jkk 会先把它收拾好。",
        );
    }
    msg
}

/// 报告末尾「怎么办」那一段。
///
/// # SVN 里的 `.gitignore` 不能建议改
///
/// 原来一律建议「挪走、或删掉对应的行」。2026-11-25 用户现场被点名的两个 `.gitignore`
/// 都是 SVN 里别人提交的：照做的话 TortoiseSVN 提交框里就多出两个被修改的文件，要么误交，
/// 要么每次提交都得记着把它们排除。受版本控制的就说明它是 SVN 里的文件、不要改它。
///
/// 这个仓库建好之后，白名单、扩展名、「尊重 .gitignore」在应用里都改不了（只有建库向导能选），
/// 所以不指向那些设置。「接下来做什么」由调用方给（`versioned_tail`）：更新 / 交付前停下时
/// 能改用 TortoiseSVN；S7 半路上、建库、重建时那句话不对，就不说（独立 review 第 1 条）。
///
/// 查不出是否受版本控制（svn 起不来等）时按受版本控制处理：多一句「不要改」的代价，
/// 比建议用户改一个团队文件小。
fn gitignore_advice(repo_root: &str, blamed: &BTreeSet<String>, versioned_tail: &str) -> String {
    let (versioned, local): (Vec<&String>, Vec<&String>) = blamed.iter().partition(|rel| {
        is_versioned(repo_root, rel).unwrap_or_else(|e| {
            log::warn!("查不出 {rel} 是否受版本控制，按受控处理：{}", e.message);
            true
        })
    });
    let show = |files: &[&String]| -> String {
        files
            .iter()
            .map(|f| format!("  - {}", display_path(repo_root, f)))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut s =
        String::from("\n工作树里的 .gitignore 优先级高于本应用生成的 .git/info/exclude。\n");
    if !local.is_empty() {
        s.push_str(&format!(
            "下面这些 .gitignore 不在 SVN 里，把它们挪走、或删掉对应的行之后再重试：\n{}\n",
            show(&local)
        ));
    }
    if !versioned.is_empty() {
        s.push_str(&format!(
            "下面这些 .gitignore 是 SVN 里的文件，不要改它们——改了就成了一处要提交的 SVN 改动：\n{}\n",
            show(&versioned)
        ));
        if !versioned_tail.is_empty() {
            s.push_str(versioned_tail);
            s.push('\n');
        }
    }
    s
}

/// 按 `label` 分组，组按文件数从多到少排；同数按标签排，保证输出稳定。
fn group_by(
    files: &[String],
    mut label: impl FnMut(&str) -> String,
) -> Vec<(String, Vec<&String>)> {
    let mut map: BTreeMap<String, Vec<&String>> = BTreeMap::new();
    for f in files {
        map.entry(label(f)).or_default().push(f);
    }
    let mut groups: Vec<(String, Vec<&String>)> = map.into_iter().collect();
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    groups
}

fn push_groups(msg: &mut String, groups: Vec<(String, Vec<&String>)>) {
    for (label, files) in groups.iter().take(MAX_GROUPS) {
        msg.push_str(&format!("  · {} 个{label}\n", files.len()));
        for f in files.iter().take(SAMPLES_PER_GROUP) {
            msg.push_str(&format!("      {f}\n"));
        }
        if files.len() > SAMPLES_PER_GROUP {
            msg.push_str(&format!(
                "      …还有 {} 个\n",
                files.len() - SAMPLES_PER_GROUP
            ));
        }
    }
    if groups.len() > MAX_GROUPS {
        let rest = &groups[MAX_GROUPS..];
        let n: usize = rest.iter().map(|(_, f)| f.len()).sum();
        msg.push_str(&format!("  …另有 {} 组，共 {n} 个\n", rest.len()));
    }
}

/// `rel` 的某个祖先目录是不是一个嵌套的 git 仓库，是则返回最外层那个目录。
///
/// 只看仓库根**以下**的目录：根自己的 `.git` 是我们的仓库。
fn nested_repo(repo_root: &str, rel: &str) -> Option<String> {
    let root = Path::new(repo_root);
    let mut dir = String::new();
    let segs: Vec<&str> = rel.split('/').collect();
    for seg in &segs[..segs.len().saturating_sub(1)] {
        if !dir.is_empty() {
            dir.push('/');
        }
        dir.push_str(seg);
        if root.join(&dir).join(".git").exists() {
            return Some(dir);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{expected_set_folded, matches_ext, mismatch_report};
    use crate::engine::git_cli::run_git;
    use crate::engine::svn_gitignore::display_path;
    use crate::error::{GitError, Result};
    use std::collections::BTreeSet;
    use std::path::Path;

    /// 第二轮 review（2026-10-28）：裁决规则一次批量查，只要有一个路径让
    /// `check-ignore` fatal，原实现整批落进「查不到裁决规则」。
    ///
    /// 真实的触发是白名单里的**目录符号链接**（`pathspec … is beyond a symbolic
    /// link`）。本机建符号链接要管理员权限，这里换成 git 同样会 fatal 的
    /// 「仓库外路径」，只钉「一个 fatal 不连累别的路径」这件事；符号链接本身的
    /// 形态由 `tests/svn_exclude.rs` 里 unix 专属的用例覆盖。
    #[test]
    fn a_path_git_refuses_to_check_does_not_cost_the_others_their_verdicts() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().to_str().unwrap();
        run_git(root, &["init", "-q"]).unwrap();
        std::fs::create_dir_all(dir.path().join("Code/Tools")).unwrap();
        std::fs::write(dir.path().join("Code/.gitignore"), "*.exe\n").unwrap();

        // fatal 的那条夹在中间：它之前、之后的路径都必须拿到裁决
        let missing = [
            "Code/Tools/a.exe".to_string(),
            "../outside.exe".to_string(),
            "Code/Tools/b.exe".to_string(),
        ];
        let unexpected = ["Code/Keep.cs".to_string()];
        let m = mismatch_report(root, "h", &missing, &unexpected, "");

        let want = format!(
            "2 个被 {} 第 1 行 `*.exe` 挡掉",
            display_path(root, "Code/.gitignore")
        );
        assert!(m.contains(&want), "fatal 前后的路径都要拿到裁决，实际：{m}");
        assert!(m.contains("1 个查不到裁决规则"), "实际：{m}");
        assert!(
            m.contains("1 个没有匹配任何规则"),
            "另一侧的裁决也不能被连累，实际：{m}"
        );
    }

    // —— 遍历提速的对照（计划 2026-11-30-follow-record-speedup.md §4.1）——

    /// 改造前的遍历，原样留作基准：每个条目 `is_dir()`（跟随 reparse point），每个目录 `canonicalize`。
    fn walk_reference(
        dir: &Path,
        root: &Path,
        extensions: &[String],
        fold: bool,
        chain: &mut Vec<std::path::PathBuf>,
        out: &mut BTreeSet<String>,
    ) -> Result<()> {
        for ent in std::fs::read_dir(dir)? {
            let ent = ent?;
            let p = ent.path();
            let name = ent.file_name().to_string_lossy().to_string();
            if name.eq_ignore_ascii_case(".svn") || name.eq_ignore_ascii_case(".git") {
                continue;
            }
            if p.is_dir() {
                let canon = std::fs::canonicalize(&p)?;
                if chain.contains(&canon) {
                    continue;
                }
                chain.push(canon);
                walk_reference(&p, root, extensions, fold, chain, out)?;
                chain.pop();
            } else {
                let rel = p
                    .strip_prefix(root)
                    .map_err(|_| GitError::new("include_set", "路径不在仓库内"))?
                    .to_string_lossy()
                    .replace('\\', "/");
                if matches_ext(&rel, extensions, fold) {
                    out.insert(rel);
                }
            }
        }
        Ok(())
    }

    /// 改造前的 [`expected_set_folded`]。
    fn expected_reference(
        repo_root: &Path,
        whitelist: &[&str],
        extensions: &[&str],
        fold: bool,
    ) -> BTreeSet<String> {
        let extensions: Vec<String> = extensions.iter().map(|e| e.to_string()).collect();
        let mut out = BTreeSet::new();
        for w in whitelist {
            let clean = w.trim_end_matches('/');
            let abs = repo_root.join(clean);
            if abs.is_file() {
                out.insert(clean.to_string());
                continue;
            }
            if abs.is_dir() {
                let mut chain = vec![std::fs::canonicalize(&abs).unwrap()];
                walk_reference(&abs, repo_root, &extensions, fold, &mut chain, &mut out).unwrap();
            }
        }
        out
    }

    /// 新旧两种遍历在同一棵树上逐条相同，大小写敏感与不敏感各比一次。
    fn assert_same_as_reference(root: &Path, whitelist: &[&str], extensions: &[&str]) {
        let wl: Vec<String> = whitelist.iter().map(|w| w.to_string()).collect();
        let ex: Vec<String> = extensions.iter().map(|e| e.to_string()).collect();
        for fold in [false, true] {
            let new = expected_set_folded(root.to_str().unwrap(), &wl, &ex, fold).unwrap();
            let old = expected_reference(root, whitelist, extensions, fold);
            assert_eq!(new, old, "fold = {fold}：新遍历与改造前的结果不同");
        }
    }

    fn touch(root: &Path, rel: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x").unwrap();
    }

    /// 普通目录树：深层、中文名、大小写混排、`.svn` / `.git`、扩展名不匹配的文件、单文件白名单条目。
    #[test]
    fn the_fast_walk_matches_the_reference_on_a_plain_tree() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        for rel in [
            "Code/Top.cs",
            "Code/a/b/c/d/e/f/Deep.cs",
            "Code/a/b/c/d/e/f/Deep.txt",
            "Code/目录/文件.cs",
            "Code/Mixed/Loud.CS",
            "Code/Mixed/quiet.cs",
            "Code/.svn/wc.db",
            "Code/sub/.git/HEAD",
            "Code/sub/.SVN/x.cs",
            "Code/empty-sibling/readme.md",
            "Assets/Scene2.unity",
            "Assets/Scene2.unity.meta",
            "Single.cs",
        ] {
            touch(root, rel);
        }
        std::fs::create_dir_all(root.join("Code/empty")).unwrap();
        assert_same_as_reference(
            root,
            &["Code/", "Assets", "Single.cs", "Missing/"],
            &[".cs", ".unity"],
        );
        assert_same_as_reference(root, &["Code/"], &["*"]);
        // 前提：真的收到了深层、中文与大小写不同的文件，比对不是两边都空
        let set = expected_set_folded(
            root.to_str().unwrap(),
            &["Code/".to_string()],
            &[".cs".to_string()],
            true,
        )
        .unwrap();
        for want in [
            "Code/a/b/c/d/e/f/Deep.cs",
            "Code/目录/文件.cs",
            "Code/Mixed/Loud.CS",
        ] {
            assert!(set.contains(want), "{want} 应在期望集合里：{set:?}");
        }
    }

    /// 建 Windows 目录 junction（不要管理员权限）。路径里的正斜杠必须换成反斜杠，理由见
    /// `tests/svn_exclude.rs` 的 `make_junction`。
    #[cfg(windows)]
    fn junction(link: &Path, target: &Path) {
        let win = |p: &Path| p.to_string_lossy().replace('/', "\\");
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", &win(link), &win(target)])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(ok, "建 junction 失败：本条测试的前提没成立，不能当成通过");
    }

    /// 名字以 `.` 或空格结尾的目录（只有 `\\?\` 路径或 WSL 建得出来，独立 review 第 2 条）：Win32 会把
    /// 短路径末尾的点和空格去掉，`read_dir` 进不去它。原实现靠 `is_dir()` 失败把它当文件，新实现必须同样处理，
    /// 而不是整次报错。
    #[cfg(windows)]
    #[test]
    fn a_directory_whose_name_ends_in_a_dot_is_treated_as_before() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        touch(root, "Code/Top.cs");
        let verbatim =
            |rel: &str| std::path::PathBuf::from(format!(r"\\?\{}\{rel}", root.display()));
        std::fs::create_dir(verbatim(r"Code\dot.")).unwrap();
        std::fs::write(verbatim(r"Code\dot.\In.cs"), "x").unwrap();
        std::fs::create_dir(verbatim(r"Code\sp ")).unwrap();
        assert_same_as_reference(root, &["Code/"], &[".cs"]);
        assert_same_as_reference(root, &["Code/"], &["*"]);
        // TempDir 走短路径删不掉它们，先用 `\\?\` 路径拆掉
        std::fs::remove_file(verbatim(r"Code\dot.\In.cs")).unwrap();
        std::fs::remove_dir(verbatim(r"Code\dot.")).unwrap();
        std::fs::remove_dir(verbatim(r"Code\sp ")).unwrap();
    }

    /// 标准库对 junction 的判定（计划 §7 原来的未决问题）：目录项类型是 symlink、不是 dir。
    /// 快路径只认 `is_dir()`，junction 一定落到原来的慢路径上。
    #[cfg(windows)]
    #[test]
    fn a_junction_entry_reports_symlink_and_not_dir() {
        let dir = tempfile::TempDir::new().unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        let link = dir.path().join("link");
        junction(&link, &target);
        let ent = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap())
            .find(|e| e.file_name() == "link")
            .unwrap();
        let ft = ent.file_type().unwrap();
        assert!(ft.is_symlink(), "junction 的目录项类型应当是 symlink");
        assert!(!ft.is_dir(), "junction 的目录项类型不应当是 dir");
        std::fs::remove_dir(&link).unwrap();
    }

    /// junction 的几种形态：指向仓库外、成环（指回白名单根、指回快路径走进来的深层目录）、
    /// 嵌套（仓库外的目录里又有 junction）、坏掉的（目标已删）。能建目录符号链接时一并比。
    #[cfg(windows)]
    #[test]
    fn the_fast_walk_matches_the_reference_across_junctions() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("repo");
        let outside = dir.path().join("outside");
        let outside2 = dir.path().join("outside2");
        let gone = dir.path().join("gone");
        for rel in ["Code/Top.cs", "Code/a/b/Mid.cs", "Code/a/b/c/Low.cs"] {
            touch(&root, rel);
        }
        touch(&outside, "Linked.cs");
        touch(&outside, "deeper/Linked2.cs");
        touch(&outside2, "Nested.cs");
        std::fs::create_dir_all(&gone).unwrap();

        let mut links = Vec::new();
        let mut link = |l: std::path::PathBuf, t: &Path| {
            junction(&l, t);
            links.push(l);
        };
        link(root.join("Code/Mirror"), &outside);
        link(outside.join("deeper/ToOther"), &outside2);
        link(root.join("Code/Loop"), &root.join("Code"));
        link(root.join("Code/a/b/c/Up"), &root.join("Code/a"));
        link(root.join("Code/Twice"), &outside);
        // 先经 junction 跳到深处、再经 junction 回到它的上层（独立 review 第 1 条）：`J` → `Code/a/b`，
        // 其中 `K` → `Code/a`。从 `J/K` 往下走到普通子目录 `b` 时，拼出来的 `Code\a\b` 已经在祖先链里
        // （`J` 压进去的），祖先链此时不按深度单调，快路径也必须查环
        touch(&root, "Deep/a/b/Leaf.cs");
        link(root.join("Deep/a/b/K"), &root.join("Deep/a"));
        link(root.join("Deep/J"), &root.join("Deep/a/b"));
        link(root.join("Code/Broken"), &gone);
        std::fs::remove_dir(&gone).unwrap();

        let mut symlinked = None;
        let sym = root.join("Code/Sym");
        if std::os::windows::fs::symlink_dir(&outside2, &sym).is_ok() {
            symlinked = Some(sym);
        }

        assert_same_as_reference(&root, &["Code/"], &[".cs"]);
        assert_same_as_reference(&root, &["Code/"], &["*"]);
        assert_same_as_reference(&root, &["Deep/"], &[".cs"]);
        let deep = expected_set_folded(
            root.to_str().unwrap(),
            &["Deep/".to_string()],
            &[".cs".to_string()],
            false,
        )
        .unwrap();
        assert!(
            !deep.iter().any(|f| f.starts_with("Deep/J/K/b/")),
            "经两条 junction 回到祖先链里已有的目录时必须截断：{deep:?}"
        );
        assert!(
            deep.contains("Deep/J/Leaf.cs"),
            "前提：junction 本身要走进去：{deep:?}"
        );
        // 前提：junction 两边都走进去了，环被截断
        let set = expected_set_folded(
            root.to_str().unwrap(),
            &["Code/".to_string()],
            &[".cs".to_string()],
            false,
        )
        .unwrap();
        for want in [
            "Code/Mirror/Linked.cs",
            "Code/Twice/Linked.cs",
            "Code/Mirror/deeper/ToOther/Nested.cs",
        ] {
            assert!(set.contains(want), "{want} 应在期望集合里：{set:?}");
        }
        // `Up` 指回的 `Code/a` 是快路径拼出来的规范路径：它与 `canonicalize(Up)` 逐字相同，环在第一次
        // 就截住，一个文件都不进；两者形式不同的话会多下探一层
        assert!(
            !set.iter()
                .any(|f| f.contains("Code/Loop/") || f.contains("Code/a/b/c/Up/")),
            "环必须在第一次遇到时截断：{set:?}"
        );

        // junction 要先拆掉，否则 TempDir 的 remove_dir_all 会顺着它删掉目标里的内容
        if let Some(s) = symlinked {
            std::fs::remove_dir(s).unwrap();
        }
        for l in links.iter().rev() {
            std::fs::remove_dir(l).unwrap();
        }
    }
}
