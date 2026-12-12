//! 基线录制：临时索引、`git-svn-id` trailer、`commit-tree` + `update-ref`。
//!
//! **这是本设计里最不能写错的一段。** 基线是「上次与 SVN 对齐时的状态」这条事实
//! 的唯一载体；它一旦录错，之后每一次失同步判定、每一次交付清单都建立在它之上，
//! 而它本身看起来完全正常。
//!
//! 四条硬要求：
//!
//! 1. **全程不碰真实 index、不碰 HEAD、不碰工作目录文件**（spec §6.3.1）
//! 2. **临时索引文件必须清理干净**，包括中途 `?` 早退的路径 → 靠 [`Drop`]
//! 3. **trailer 三字段缺一不可**，解析失败即「这不是 baseline」（spec §6.4.1）
//! 4. **`update-ref` 必须带旧 OID 作比较条件**

use crate::engine::git_cli::{
    run_git, run_git_code, run_git_env, run_git_stdin, run_git_stdin_env,
};
use crate::engine::svn_basemap::{format_message, parse_message, BaseMap, MAX_MAP_ENTRIES};
use crate::engine::svn_config::BASELINE_BRANCH;
use crate::engine::svn_nested::NestedGit;
use crate::error::{GitError, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// `git update-ref` 用来表示「这个 ref 现在必须不存在」的哨兵旧值。
///
/// 2026-09-14 实测：ref 不存在时带这个值退出 0；ref 已存在时退出 128
/// （`cannot lock ref …: reference already exists`）且 ref 不动。
const ZERO_OID: &str = "0000000000000000000000000000000000000000";

/// 白名单条目 → 传给 git 的 pathspec。
///
/// `add_all` 与 `ls_others` 必须用**同一份**：预检靠 `ls_others` 预言 `add_all`
/// 会收什么，两边的 pathspec 一旦写分叉（比如一边去了尾斜杠、一边加了 `:(literal)`），
/// 预检就会给出假通过或假阻断，而且没有任何测试会变红。
fn w_pathspecs(w_paths: &[String]) -> Vec<String> {
    w_paths
        .iter()
        .map(|w| w.replace('\\', "/"))
        .filter(|w| !w.is_empty())
        .collect()
}

/// 同一进程内的序号，保证同一纳秒里建的两个临时索引也不同名。
static SEQ: AtomicU64 = AtomicU64::new(0);

/// 一次录制用的候选索引。
///
/// # 为什么必须是**同一份**索引贯穿核对与录制
///
/// spec §6.3.1：「核对与录制必须使用同一份候选索引」「不得核对一次后又重新
/// `git add` 另录一棵树」。两次 `git add` 之间磁盘可能变了，于是核对通过的是 A、
/// 录进基线的是 B——而两者都不报错。
///
/// # 为什么是 `GIT_INDEX_FILE`
///
/// `git add` 没有 `--index-output`（只有 `git read-tree` 有），环境变量是把
/// `git add` 引到临时索引上的唯一手段。走 [`run_git_env`] 而不是自己起进程，
/// 见 `AGENTS.md` §7.3。
///
/// # 清理
///
/// 靠 `Drop`，不靠调用点记得删：录制序列有五六步，任何一步 `?` 早退都不能在
/// 用户的 `.git/` 里留下一个孤儿索引文件。
#[derive(Debug)]
pub struct TempIndex {
    path: PathBuf,
}

impl TempIndex {
    /// 从**空索引**起步。初始化向导与 Phase 1 的 R2 用它（spec §6.3.1）。
    ///
    /// 不预先创建文件——git 见到 `GIT_INDEX_FILE` 指向一个不存在的路径时会当成
    /// 空索引，第一次写入时再建出来。
    pub fn empty(repo_root: &str) -> Result<Self> {
        let path = unique_index_path(repo_root)?;
        // 理论上不会撞名（pid + 纳秒 + 进程内序号），但真撞上时留着上一份内容
        // 会让这次录制从别人的索引起步，比多删一个文件危险得多。
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        Ok(Self { path })
    }

    /// 从**当前 HEAD 树**起步。其余录制入口用它（spec §6.3.1）。
    ///
    /// HEAD 未出生时报错而不是退化成空索引：2026-09-14 实测
    /// `git read-tree HEAD` 在那种情况下退出 128（`fatal: Not a valid object
    /// name HEAD`）。静默当成空会让「从 HEAD 起步」的入口悄悄变成「从空起步」，
    /// 两者录出来的 tree 未必相同——差别恰恰是「HEAD 里有、磁盘上没有」的文件。
    pub fn from_head(repo_root: &str) -> Result<Self> {
        let idx = Self::empty(repo_root)?;
        idx.git(repo_root, &["read-tree", "HEAD"]).map_err(|e| {
            GitError::new(
                "svn_baseline_no_head",
                format!(
                    "读不到 HEAD，没法从 HEAD 树起步建候选索引。\
                     首个基线与重建基线（R2）应当用 TempIndex::empty。原始错误：{}",
                    e.message
                ),
            )
        })?;
        Ok(idx)
    }

    /// 从 `tree` 起步，**沿用真实索引里没变的条目的 stat**（做法与退路见
    /// [`build_index_keeping_stat`]）。
    ///
    /// 跟进的录制用它代替 [`TempIndex::empty`]：从空索引起步的条目没有 stat，`git add -A`
    /// 只能把白名单里的文件逐个读出来哈希。2026-11-01 实测一万五千个文件：add + write-tree
    /// 从 9.2 秒降到 0.38 秒，录出的树 OID 相同。stat 只是缓存，内容仍以磁盘为准：
    /// 复制时保留了索引文件的 mtime，racily clean 的条目照样会被重新哈希。
    pub fn from_tree_keeping_stat(repo_root: &str, tree: &str) -> Result<Self> {
        let index = git_dir(repo_root)?.join("index");
        build_index_keeping_stat(repo_root, &index, tree)
    }

    /// 在候选索引上 `git add -A -- <W-path>`。
    ///
    /// # 空列表是 no-op，绝不能退化成「全部」
    ///
    /// `git add -A` 不带 pathspec 会收整个仓库——包括任意深度的 `.svn/`，
    /// 而那玩意被 git 跟踪之后一次 checkout 就能毁掉一个正在用的工作副本
    /// （spec §6.3）。`AGENTS.md` §6.2 记过本仓库已经因空 pathspec 误伤过一次。
    pub fn add_all(&self, repo_root: &str, w_paths: &[String]) -> Result<()> {
        self.add_all_nested(repo_root, w_paths, &NestedGit::default())
    }

    /// 同 [`Self::add_all`]，另外处理白名单里的嵌套 git 仓库（[`crate::engine::svn_nested`]）：
    /// SVN 管的先放占位条目，git 才会进去收文件；SVN 不管的整个排除，不会被记成子模块指针。
    ///
    /// 有排除项时 pathspec 一律从 stdin 传：目录多时命令行会超过 Windows 约 32K 字符的上限，
    /// 而 `--pathspec-from-file` 不能与命令行上的 pathspec 并用，白名单的也一起走 stdin。
    /// 没有嵌套仓库时命令与原来逐字相同。
    pub fn add_all_nested(
        &self,
        repo_root: &str,
        w_paths: &[String],
        nested: &NestedGit,
    ) -> Result<()> {
        let paths = w_pathspecs(w_paths);
        if paths.is_empty() {
            return Ok(());
        }
        if nested.is_empty() {
            let mut args: Vec<&str> = vec!["add", "-A", "--"];
            args.extend(paths.iter().map(String::as_str));
            self.git(repo_root, &args)?;
            return Ok(());
        }
        // 排除不只是「不收新文件」：`add -A` 也不会去摘被排除目录里**已在索引里**的条目。从旧基线
        // 起步时，服务器上删掉了、本地因为留着未版本控制文件而变成 `?` 的目录，旧条目会留下来，
        // 纳入集合核对随即失败、退回空索引全量重录（独立 review 第 1 条）。这些目录服务器 rN 上都没有，
        // 先摘掉，与不排除时 `add -A` 的结果相同
        let stale: Vec<IndexEdit> = self
            .stage_modes(repo_root)?
            .into_keys()
            .filter(|p| nested.is_unmanaged(p))
            .map(|path| IndexEdit::Remove { path })
            .collect();
        self.apply_edits(repo_root, &stale)?;
        let seeds = self.seed_nested(repo_root, nested)?;
        let mut input = Vec::new();
        let excludes = nested.exclude_pathspecs(repo_root)?;
        for p in paths.iter().chain(&excludes) {
            input.extend_from_slice(p.as_bytes());
            input.push(0);
        }
        self.git_stdin(
            repo_root,
            &["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
            &input,
        )?;
        // `git add -A` 已经把磁盘上不存在的占位条目当删除摘掉（git 2.51 实测）；再摘一次兜底，
        // 不让它混进基线树
        self.unseed(repo_root, &seeds)
    }

    /// 给每个 SVN 管的嵌套仓库放一条占位条目（空 blob，磁盘上不存在）。返回放了哪些路径。
    ///
    /// git 只要在索引里看到某目录下已有条目，就会走进带 `.git` 的目录收文件，新文件也收；
    /// 从空索引起步时那里没有条目，整个目录会被记成一条子模块指针。
    fn seed_nested(&self, repo_root: &str, nested: &NestedGit) -> Result<Vec<String>> {
        let seeds = nested.seed_paths(repo_root);
        if seeds.is_empty() {
            return Ok(seeds);
        }
        // 只算 OID、不写对象：`--index-info` 不要求对象存在（git 2.51 实测），预检也就一个对象都不写。
        // 不带 `--path`：占位路径不该跑 clean 过滤器（lfs、required 的自定义 filter 只会多一个失败点）
        let empty = run_git_stdin(repo_root, &["hash-object", "--stdin"], b"")?
            .trim()
            .to_string();
        let mut input = Vec::new();
        for p in &seeds {
            input.extend_from_slice(
                format!("100644 {empty}\t{}", normalize_entry_path(p)?).as_bytes(),
            );
            input.push(0);
        }
        self.git_stdin(repo_root, &["update-index", "-z", "--index-info"], &input)?;
        Ok(seeds)
    }

    /// 摘掉占位条目。已经不在索引里的照样成功。
    fn unseed(&self, repo_root: &str, seeds: &[String]) -> Result<()> {
        if seeds.is_empty() {
            return Ok(());
        }
        let mut input = Vec::new();
        for p in seeds {
            input.extend_from_slice(normalize_entry_path(p)?.as_bytes());
            input.push(0);
        }
        self.git_stdin(
            repo_root,
            &["update-index", "--force-remove", "-z", "--stdin"],
            &input,
        )?;
        Ok(())
    }

    /// 把这些磁盘上的文件逐个放进候选索引，**不看忽略规则**。
    ///
    /// 只给「尊重 .gitignore」时补回「已在基线里、被后来的 `.gitignore` 挡住」的文件用
    /// （`WScope::hidden_tracked_on_disk`）：`add -A` 收不到它们，而 git 的语义是已跟踪
    /// 文件不受 `.gitignore` 影响，从空索引起步的入口必须把它们补回来。
    ///
    /// 用 `update-index --add -z --stdin`：它本来就不读忽略规则；路径逐条字面处理，
    /// 没有 pathspec 魔法；走 stdin 不受命令行长度限制。内容按路径套用行尾过滤器，
    /// 与 `git add` 得到的 blob 相同。
    ///
    /// 空列表是 no-op。调用方保证每条路径在磁盘上都是文件——不存在的路径
    /// `update-index` 会直接报错。
    pub fn add_paths(&self, repo_root: &str, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut input = Vec::new();
        for p in paths {
            input.extend_from_slice(normalize_entry_path(p)?.as_bytes());
            input.push(0);
        }
        let idx = self.path.to_string_lossy().to_string();
        run_git_stdin_env(
            repo_root,
            &["update-index", "--add", "-z", "--stdin"],
            &input,
            &[("GIT_INDEX_FILE", &idx)],
        )?;
        Ok(())
    }

    /// 候选索引的**完整** `git ls-files -z` 结果。
    ///
    /// 故意不带 pathspec、也不按扩展名过滤（spec §6.3.1 原文：「不能再按扩展名
    /// 过滤，以免藏掉多收的文件」）。核对要的正是「这个索引里到底有什么」。
    ///
    /// `-z` 不能省：不带它 git 会按 `core.quotePath` 把非 ASCII 路径转义成
    /// `"Code/\350\247\222\350\211\262.cs"`，而期望集合是遍历磁盘得到的原始字符串，
    /// 两者永远对不上——每个装了中文文件名的工程都会在初始化时被误报阻断。
    pub fn ls_files(&self, repo_root: &str) -> Result<BTreeSet<String>> {
        let out = self.listing(repo_root, ListAs::Plain)?;
        Ok(out
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// 在候选索引的视角下，`<W-path>` 里「未跟踪且没被忽略」的文件——即此刻
    /// `add_all` **将会**收进来的东西，但不写任何对象。
    ///
    /// 只用于 `git add` 之前的预检（[`crate::engine::svn_include_check::dry_run_include_set`]），
    /// 不替代最终核对：最终核对读的是 `add_all` 之后的真索引。
    ///
    /// 嵌套的 git 仓库在输出里是一条带尾斜杠的目录（`Code/Plugin/`），这里去掉尾斜杠，
    /// 与 `git add` 之后索引里那条子模块指针（`Code/Plugin`）同形。
    ///
    /// 空列表返回空集：`ls-files -o` 不带 pathspec 会列出整个仓库。
    pub fn ls_others(&self, repo_root: &str, w_paths: &[String]) -> Result<BTreeSet<String>> {
        let paths = w_pathspecs(w_paths);
        if paths.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut args: Vec<&str> = vec!["ls-files", "-o", "--exclude-standard", "-z", "--"];
        args.extend(paths.iter().map(String::as_str));
        let out = self.git(repo_root, &args)?;
        Ok(out
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_string())
            .collect())
    }

    /// 同 [`Self::ls_others`]，口径与 [`Self::add_all_nested`] 相同：SVN 管的嵌套仓库先放占位条目
    /// （占位条目是已跟踪的，不出现在输出里），SVN 不管的目录在输出上滤掉——`ls-files` 没有
    /// `--pathspec-from-file`，排除项放命令行可能超长。没提交的嵌套仓库在输出里只是一条 `目录/`，
    /// 不会让命令失败。
    pub fn ls_others_nested(
        &self,
        repo_root: &str,
        w_paths: &[String],
        nested: &NestedGit,
    ) -> Result<BTreeSet<String>> {
        if w_pathspecs(w_paths).is_empty() {
            return Ok(BTreeSet::new());
        }
        let seeds = self.seed_nested(repo_root, nested)?;
        let mut out = self.ls_others(repo_root, w_paths)?;
        self.unseed(repo_root, &seeds)?;
        nested.drop_unmanaged(&mut out);
        Ok(out)
    }

    /// 某个路径在候选索引里已有的 mode（`100644` / `100755` / `120000`…）。
    ///
    /// 不在索引里返回 `None`——**不要编一个默认值出来**：调用方要靠这个区分
    /// 「替换一个已有条目」和「新建一个磁盘上没有的条目」（`deleted` / `missing`
    /// 的形态，spec §16 R2a）。
    pub fn stage_mode(&self, repo_root: &str, path: &str) -> Result<Option<String>> {
        let p = normalize_entry_path(path)?;
        // `-s` 的输出形如 `100644 <oid> 0\tCode/A.cs`。`--` 后面跟精确路径，
        // 不是 glob，所以最多一行。
        let out = self.git(repo_root, &["ls-files", "-s", "--", &p])?;
        Ok(out
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().next())
            .map(str::to_string))
    }

    /// 把 `bytes` 写成一个 blob，并挂到候选索引的 `path` 上。
    ///
    /// spec §16 R2b 的「取回 BASE」动作。**只动索引，不写磁盘**——这是整条重建
    /// 流程对工作目录只读的关键，也是它与 `svn revert` 的本质区别。
    ///
    /// mode 沿用该路径在索引里已有的值；不在索引里（服务器上有、磁盘上没有）
    /// 则用 `100644`。**不自己判断可执行位**：Windows 上 `core.fileMode` 通常是
    /// false，`git add` 一律给 100644，替换动作没有理由顺手改掉一个与本期无关的
    /// 属性。
    pub fn replace_blob(&self, repo_root: &str, path: &str, bytes: &[u8]) -> Result<()> {
        let oid = hash_blob(repo_root, path, bytes)?;
        self.apply_edits(
            repo_root,
            &[IndexEdit::Put {
                path: path.to_string(),
                oid,
            }],
        )
    }

    /// 把一条路径从候选索引里摘掉。
    ///
    /// spec §16 R2b 的「剔除」动作：服务器 rN 上没有这个文件（本地 `svn add` 了
    /// 没提交，或者压根没版本控制）。**磁盘上的文件原样保留**——它是用户的内容，
    /// 只是不属于基线。
    pub fn remove_path(&self, repo_root: &str, path: &str) -> Result<()> {
        self.apply_edits(
            repo_root,
            &[IndexEdit::Remove {
                path: path.to_string(),
            }],
        )
    }

    /// 一次写入一批替换与剔除（R2b 批量版，计划 2026-11-08-svn-follow-batch Task 1）。
    ///
    /// 原来每个脏文件一次 `ls-files -s` + 一次 `update-index --cacheinfo`、每个剔除一次
    /// `update-index --force-remove`；用户机器上一次跟进 192 个脏文件，单这几类就是近 300 个进程。
    /// 这里固定两个：一次 `ls-files -s -z` 读出现有条目，一次 `update-index -z --index-info`。
    ///
    /// - `Put` 沿用索引里此刻已有的 mode（本批前面剔除过的不算），没有则 `100644`，理由见
    ///   [`TempIndex::replace_blob`]。
    /// - `Remove` 等价于 `--force-remove`：磁盘上还在也摘掉（`0 <零 OID>` 行，实测 X1）。
    /// - 编辑按给定顺序生效，与逐条执行的结果相同。
    /// - 空列表 no-op，不起进程；任何一条路径为空都整批拒绝（实测 X6：git 只警告不报错）。
    ///
    /// # 文件 / 目录冲突必须自己查
    ///
    /// 实测 X3：`--index-info` 遇到「索引里有文件 `Code/F`，又放 `Code/F/Y.cs`」会**静默替换**，
    /// 把 `Code/F` 挤掉；旧写法 `--cacheinfo` 同样情形报错退出。挤掉的条目不在改写清单 `S` 里，
    /// 基线就悄悄少一个文件、体检的判据也跟着变了。所以：放进来的路径的祖先是现有条目、或者有
    /// 现有条目在它下面，而那个条目不在本批的剔除里，就整批报 `svn_baseline_index_conflict`，
    /// 索引不动。本批里先剔除再放（文件变目录）与逐条执行一样是允许的。
    ///
    /// 一批是原子的：校验在写之前做完，git 自己遇到坏行也是整批不写（实测 X8）。
    pub fn apply_edits(&self, repo_root: &str, edits: &[IndexEdit]) -> Result<()> {
        if edits.is_empty() {
            return Ok(());
        }
        let mut normalized: Vec<(Option<&str>, String)> = Vec::with_capacity(edits.len());
        for e in edits {
            match e {
                IndexEdit::Put { path, oid } => {
                    normalized.push((Some(oid.as_str()), normalize_entry_path(path)?))
                }
                IndexEdit::Remove { path } => normalized.push((None, normalize_entry_path(path)?)),
            }
        }
        let current = self.stage_modes(repo_root)?;
        // 按顺序模拟每一步之后索引里有哪些路径，冲突判定与旧的逐条执行一致
        let mut present: BTreeSet<String> = current.keys().cloned().collect();
        let mut input = Vec::new();
        for (oid, p) in &normalized {
            match oid {
                Some(oid) => {
                    if let Some(other) = displaced_entry(&present, p) {
                        // 子模块指针是 git 把一个嵌套仓库整个记成了一条（spec 2026-12-11-svn-nested-git-design），
                        // 说成「一个是文件」会把人引到错的方向上
                        let what = if current.get(&other).map(String::as_str) == Some("160000") {
                            format!(
                                "`{other}` 是一个嵌套的 git 仓库，git 只给它记了一条子模块指针、没收里面的文件"
                            )
                        } else {
                            format!("它与已有的 `{other}` 一个是文件、一个是目录")
                        };
                        return Err(GitError::new(
                            "svn_baseline_index_conflict",
                            format!(
                                "要放进候选索引的 `{p}` 放不进去：{what}。\
                                 放进去会把 `{other}` 挤掉，而它不在这次要改写的清单里。\
                                 没有写入任何条目。"
                            ),
                        ));
                    }
                    // 本批里先剔除过的路径不再沿用旧 mode：逐条执行时它已经不在索引里了（独立 review）
                    let mode = current
                        .get(p)
                        .filter(|_| present.contains(p))
                        .map_or("100644", String::as_str);
                    input.extend_from_slice(format!("{mode} {oid}\t{p}\0").as_bytes());
                    present.insert(p.clone());
                }
                None => {
                    input.extend_from_slice(format!("0 {ZERO_OID}\t{p}\0").as_bytes());
                    present.remove(p);
                }
            }
        }
        self.git_stdin(
            repo_root,
            &["update-index", "-z", "--add", "--index-info"],
            &input,
        )?;
        Ok(())
    }

    /// 候选索引里全部条目的路径 → mode（`git ls-files -s -z`，一个进程）。
    ///
    /// 只取 stage 0 之外的条目也照收：候选索引从树或磁盘建出来，不会有冲突态，
    /// 万一有，同一路径后出现的覆盖先出现的，mode 只用来沿用、不影响内容。
    pub fn stage_modes(&self, repo_root: &str) -> Result<BTreeMap<String, String>> {
        let out = self.git(repo_root, &["ls-files", "-s", "-z"])?;
        // 实测 X9：每条形如 `<mode> <oid> <stage>\t<path>`，路径里可以有空格，按第一个 `\t` 切
        Ok(out
            .split('\0')
            .filter_map(|rec| {
                let (meta, path) = rec.split_once('\t')?;
                let mode = meta.split_whitespace().next()?;
                Some((path.to_string(), mode.to_string()))
            })
            .collect())
    }

    /// 候选索引里全部条目的路径 → blob OID（`ls-files --stage -z`，走 libgit2）。
    ///
    /// 只给录制被拦下之后的核对用（`svn_init::changed_during_recording`）：比的是录进去的内容。
    pub fn blob_oids(&self, repo_root: &str) -> Result<BTreeMap<String, String>> {
        let out = self.listing(repo_root, ListAs::Stage)?;
        // 每条形如 `<mode> <oid> <stage>\t<path>`，路径里可以有空格，按第一个 `\t` 切
        Ok(out
            .split('\0')
            .filter_map(|rec| {
                let (meta, path) = rec.split_once('\t')?;
                let oid = meta.split_whitespace().nth(1)?;
                Some((path.to_string(), oid.to_string()))
            })
            .collect())
    }

    /// 把候选索引写成一棵 tree，返回它的 OID。
    pub fn write_tree(&self, repo_root: &str) -> Result<String> {
        Ok(self.git(repo_root, &["write-tree"])?.trim().to_string())
    }

    /// 临时索引文件的位置。测试用来确认它被清掉了。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 绝对路径，给调用方自己拼 `GIT_INDEX_FILE` 用（`svn_replay` 构造 C'）。
    ///
    /// 必须是绝对路径（W19）：git 在 `repo_root` 下运行，相对路径会被它按 `repo_root`
    /// 再解析一次，指到别处去。
    pub fn abs_path(&self) -> Result<String> {
        abs_utf8(&self.path)
    }

    fn git(&self, repo_root: &str, args: &[&str]) -> Result<String> {
        let p = self.path.to_string_lossy().to_string();
        run_git_env(repo_root, args, &[("GIT_INDEX_FILE", &p)])
    }

    /// 这份索引的 `ls-files` 列表，走 libgit2（[`index_listing`]）。
    fn listing(&self, repo_root: &str, how: ListAs) -> Result<String> {
        index_listing(repo_root, &self.path, how)
    }

    fn git_stdin(&self, repo_root: &str, args: &[&str], stdin: &[u8]) -> Result<String> {
        let p = self.path.to_string_lossy().to_string();
        run_git_stdin_env(repo_root, args, stdin, &[("GIT_INDEX_FILE", &p)])
    }
}

/// 索引条目路径的归一：正斜杠、非空。
///
/// 空路径单独拦住，不交给 git 去解释。`git update-index --force-remove -- ""` 的
/// 行为不该由我们去猜，而本仓库已经因为空 pathspec 误伤过一次（`AGENTS.md` §6.2）。
fn normalize_entry_path(path: &str) -> Result<String> {
    let p = path.replace('\\', "/");
    if p.trim().is_empty() {
        return Err(GitError::new(
            "svn_baseline_empty_path",
            "索引条目的路径是空的。空 pathspec 在本仓库造成过一次误伤，一律拒绝。",
        ));
    }
    Ok(p)
}

/// [`TempIndex::apply_edits`] 的一条编辑。路径是仓库相对路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexEdit {
    /// 把这个 blob 挂到路径上：替换已有条目（沿用 mode），或新建（`100644`）。
    Put { path: String, oid: String },
    /// 摘掉这条路径的条目，磁盘不动。
    Remove { path: String },
}

/// 把 `bytes` 当作 `path` 的内容写成 blob，返回 OID。只写对象库，不动任何索引。
///
/// 可以多线程同时调：对象写入是「临时文件 + 改名」，并发写同一个对象也安全。
pub fn hash_blob(repo_root: &str, path: &str, bytes: &[u8]) -> Result<String> {
    hash_blob_inner(repo_root, path, bytes, true)
}

/// 同 [`hash_blob`]，只算 OID、不写对象库。只读的核对（手动体检）用它。
pub fn hash_blob_dry(repo_root: &str, path: &str, bytes: &[u8]) -> Result<String> {
    hash_blob_inner(repo_root, path, bytes, false)
}

fn hash_blob_inner(repo_root: &str, path: &str, bytes: &[u8], write: bool) -> Result<String> {
    let p = normalize_entry_path(path)?;
    // ⚠️ **`--path` 不能省。**
    //
    // `git hash-object --stdin` 默认**不跑任何过滤器**，而 `git add` 会。本机
    // （以及多数 Windows 开发机）`core.autocrlf=true`，于是同一个文件走两条路会
    // 得到两个不同的 blob。2026-09-17 实测，一个 `svn:eol-style=native` 的文件：
    //
    // ```text
    // 磁盘                    = "n1\r\n"   CRLF
    // git add -A 之后的 blob  = "n1\n"     LF    ← autocrlf 归一了
    // hash-object --stdin     = "n1\r\n"   CRLF  ← 没归一
    // ```
    //
    // 后果是**这个文件在基线里长什么样，取决于它当时脏不脏**：在脏工作副本上
    // 重建一次，行尾整个翻一遍，工作分支上凭空出现「每一行都改了」的假 diff。
    //
    // `--path <路径>` 让 hash-object 按该路径**应当适用的**属性跑过滤器
    // （autocrlf、`.gitattributes` 的 text/eol 规则都算），与 `git add` 对齐。
    // 对齐的基准必须是 `git add`——树里绝大部分内容是它录进去的。
    //
    // 也因此不能为了批量改用 `--stdin-paths`：那条读的是磁盘文件，按的是磁盘路径的属性。
    let args: &[&str] = if write {
        &["hash-object", "-w", "--path", &p, "--stdin"]
    } else {
        &["hash-object", "--path", &p, "--stdin"]
    };
    let oid = run_git_stdin(repo_root, args, bytes)?.trim().to_string();
    if oid.is_empty() {
        return Err(GitError::new(
            "svn_baseline_hash_object",
            format!("`{p}` 的内容写成 blob 之后没拿到 OID"),
        ));
    }
    Ok(oid)
}

/// 把 `p` 放进 `present` 这组路径时会被挤掉的那一条：`p` 的某个祖先是文件条目，或者有条目在
/// `p/` 下面。没有冲突时 `None`。
fn displaced_entry(present: &BTreeSet<String>, p: &str) -> Option<String> {
    let ancestor = p
        .match_indices('/')
        .map(|(i, _)| &p[..i])
        .find(|a| present.contains(*a));
    if let Some(a) = ancestor {
        return Some(a.to_string());
    }
    let prefix = format!("{p}/");
    present
        .range(prefix.clone()..)
        .next()
        .filter(|k| k.starts_with(&prefix))
        .cloned()
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        // 删不掉也不能 panic——Drop 里 panic 会在展开途中直接 abort。
        // 留一个孤儿索引文件是可容忍的，把应用干掉不是。
        let _ = std::fs::remove_file(&self.path);
    }
}

fn unique_index_path(repo_root: &str) -> Result<PathBuf> {
    unique_git_dir_path(repo_root, "index")
}

/// `.git/` 下一个本进程独占的文件名（pid + 纳秒 + 序号）。
pub(crate) fn unique_git_dir_path(repo_root: &str, ext: &str) -> Result<PathBuf> {
    Ok(git_dir(repo_root)?.join(unique_file_name(ext)))
}

/// 本进程独占的临时文件名（pid + 纳秒 + 序号）。
fn unique_file_name(ext: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("mygitclient-{}-{}-{}.{ext}", std::process::id(), nanos, seq)
}

/// 用完即删的临时文件；`?` 早退时也由 [`Drop`] 删掉。
pub(crate) struct TempFile {
    path: PathBuf,
}

/// 绝对、UTF-8 的路径字符串，用来交给 git 的参数或环境变量。
fn abs_utf8(p: &Path) -> Result<String> {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()?.join(p)
    };
    abs.to_str().map(str::to_string).ok_or_else(|| {
        GitError::new(
            "svn_baseline",
            format!("临时文件路径不是合法的 UTF-8：{}", abs.display()),
        )
    })
}

impl TempFile {
    /// 在 `.git/` 下建一个本进程独占的临时文件并写入 `bytes`（commit message 用，W27）。
    pub(crate) fn in_git_dir(repo_root: &str, ext: &str, bytes: &[u8]) -> Result<Self> {
        Self::create(unique_git_dir_path(repo_root, ext)?, bytes)
    }

    /// 绝对路径（理由同 [`TempIndex::abs_path`]）。
    pub(crate) fn abs_path(&self) -> Result<String> {
        abs_utf8(&self.path)
    }

    /// 给 svn 当参数读的临时文件（`--targets`）：优先放 `.git/`，不是 git 仓库时退回系统临时目录。
    ///
    /// svn.exe 按系统代码页取命令行参数（日志 Task 4），`%TEMP%` 里有代码页表示不了的字符
    /// （用户名是中文、系统代码页是 1252）时路径传进去就坏了，每次必败。`.git/` 下配合
    /// [`Self::svn_arg`] 的相对路径是纯 ASCII，与用户名、仓库路径都无关。
    ///
    /// 退路只为纯 SVN 的工作副本（体检不要求是 git 仓库）；录制时一定有 `.git/`。
    pub(crate) fn for_svn_arg(repo_root: &str, ext: &str, bytes: &[u8]) -> Result<Self> {
        let path = match unique_git_dir_path(repo_root, ext) {
            Ok(p) => p,
            Err(_) => {
                let name = unique_file_name(ext);
                std::env::temp_dir().join(name)
            }
        };
        Self::create(path, bytes)
    }

    /// 传给 svn 的写法：svn 以 `repo_root` 为 cwd，文件在它底下时用相对路径（纯 ASCII），
    /// 否则（worktree 的 git dir、系统临时目录）用完整路径。
    ///
    /// 两边先 canonicalize 再比：libgit2 给的 git dir 与 `repo_root` 可能是同一目录的
    /// 不同写法（8.3 短名 / 长名、大小写），按字符串比前缀会对不上，退回中文绝对路径。
    pub(crate) fn svn_arg(&self, repo_root: &str) -> String {
        let canon = std::fs::canonicalize(&self.path)
            .and_then(|f| Ok((f, std::fs::canonicalize(repo_root)?)));
        let rel = match &canon {
            Ok((f, root)) => f.strip_prefix(root).ok(),
            Err(_) => None,
        };
        rel.or_else(|| self.path.strip_prefix(repo_root).ok())
            .unwrap_or(&self.path)
            .to_string_lossy()
            .to_string()
    }

    fn create(path: PathBuf, bytes: &[u8]) -> Result<Self> {
        use std::io::Write;
        // `create_new`：名字撞上别人的文件时宁可失败，也不覆盖
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        // 先建 guard 再写：写到一半失败时文件也会被删
        let guard = Self { path };
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(guard)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        // 删不掉也不能 panic（见 TempIndex::drop 的同一条理由）
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 临时索引放进 `.git/`：与真实索引同一个文件系统（`write_tree` 之后的对象要落在
/// 同一个对象库），且随仓库一起被清理，不会留在用户的工作目录里被 TortoiseSVN
/// 看见。位置问 git 要而不是拼 `repo_root/.git`——worktree 里 `.git` 是个文件。
/// 持有 git 自己的 `.git/index.lock` —— **索引的互斥量**。
///
/// # 为什么是 git 的锁，不是我们自己发明一把
///
/// 要防的是「校验完索引、还没写进去」这段时间里**别的 git 工具**（IDE 的 git
/// 集成、用户的终端、另一个 GUI）往索引里 `git add` 东西。我们自己的应用级锁
/// 它们根本不看，所以那种锁挡不住这件事——能挡住的只有每个 git 进程都尊重的
/// 那一把。
///
/// 2026-09-25 实测确认这三点成立（probe-lock.sh）：
///
/// ```text
/// 持锁期间 git add           → fatal: Unable to create '…/.git/index.lock'，退出 128，索引没动
/// 持锁期间 git diff-index    → 退出 0，纯读不需要锁，所以校验照常做得了
/// 换索引                     → GIT_INDEX_FILE=<临时> read-tree 生成，再 rename 覆盖
/// ```
///
/// 于是「校验 + 换上」之间没有任何窗口，这是**真正的 compare-and-swap**，
/// 不是把窗口缩小。
///
/// # 崩溃留下的残锁
///
/// 与 git 自己留下的残锁完全同形：下一次任何 git 写操作都会报
/// 「Another git process seems to be running」并指出文件路径。这是用户已经见过
/// 的、有现成处置办法的失败形态，所以这里不另造一套超时或抢占逻辑——
/// 自动抢占别人的索引锁比留一个残锁危险得多。
pub struct IndexLock {
    path: PathBuf,
    /// 锁文件已经被 rename 成 `.git/index`：这把锁不再属于我们，Drop 不能再去删——
    /// 那个路径上此刻可能是别的 git 进程刚建的锁。
    released: bool,
}

impl IndexLock {
    pub fn acquire(repo_root: &str) -> Result<Self> {
        let path = git_dir(repo_root)?.join("index.lock");
        // `create_new` = O_EXCL：存在即失败，判断与创建是同一次系统调用。
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => Ok(Self {
                path,
                released: false,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(GitError::new(
                "svn_index_busy",
                format!(
                    "另一个 git 进程正在占用这个仓库的索引（{}）。\
                     请等它结束后重试；如果确认没有 git 在跑，那是上一次崩溃留下的\
                     残锁，手工删掉该文件即可。",
                    path.display()
                ),
            )),
            Err(e) => Err(e.into()),
        }
    }

    /// 锁文件的位置。跟进把它当工作副本写（W23：`GIT_INDEX_FILE=<它>` 时 git 锁的是
    /// `index.lock.lock`，外部 git 照样被 `index.lock` 挡住），写完 rename 成 `.git/index`。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 绝对路径，给 `GIT_INDEX_FILE` 用（W19）。
    pub(crate) fn abs_path(&self) -> Result<String> {
        abs_utf8(&self.path)
    }

    pub(crate) fn is_released(&self) -> bool {
        self.released
    }

    /// 锁文件已经换成 `.git/index`，交出所有权。
    pub(crate) fn release(&mut self) {
        self.released = true;
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        // 删不掉也不能 panic（见 TempIndex::drop 的同一条理由）。
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 把真实索引换成 `target` 树，**但只在它此刻仍等于 `expect` 树时**。
///
/// 全程持有 [`IndexLock`]，所以「校验」与「换上」之间别的 git 进程进不来。
/// 磁盘上的文件一个都不碰：新索引是用 `read-tree`（**不带 `-u`**）在一个独立的
/// 临时索引文件里生成的，再整体 rename 覆盖 `.git/index`。
pub fn swap_index_to_tree(repo_root: &str, expect: &str, target: &str) -> Result<()> {
    {
        let _lock = IndexLock::acquire(repo_root)?;

        // 纯读，不需要索引锁；而锁在我们手里，所以这个结论一直有效到 rename 为止。
        let (code, _) = run_git_code(repo_root, &["diff-index", "--cached", "--quiet", expect])?;
        if code != 0 {
            return Err(GitError::new(
                "svn_index_moved",
                "索引已经不是预期的样子了（有别的 git 操作动过它）。\
                 这次不会覆盖它。",
            ));
        }

        let index = git_dir(repo_root)?.join("index");
        let staging = build_index_keeping_stat(repo_root, &index, target)?;
        // rename 覆盖：锁在手里，没有别的 git 进程会同时读写 .git/index。
        // 这正是 git 自己换索引的做法（写 index.lock 再 rename）。
        std::fs::rename(staging.path(), &index)?;
        // `staging` 的 Drop 会去删一个已经不存在的路径，`let _ =` 吃掉即可。
    }
    Ok(())
}

/// 给真实索引里 stat 对不上的条目按磁盘回填 stat。
///
/// [`swap_index_to_tree`] 只沿用没变的条目的 stat，变了的条目是 0；不回填的话，
/// 行尾迁移改写全部 blob、一次大的 `svn update` 之后，又是每次刷新全量哈希（独立
/// review）。refresh 只哈希 stat 对不上的条目，代价与这次变了的文件数成正比；与磁盘
/// 不一致（有本地改动）的条目照旧留 0。`-q` 下有修改 / 删除也返回 0（2026-10-30 实测）。
///
/// # 由调用方在流程走完后调，不放进 swap
///
/// 行尾迁移是「先换索引、再 `update-ref`」。refresh 放在 swap 里，这一次全量哈希就夹在
/// 两步之间，几十秒里索引已是新基线、分支还指着旧的，外部 `git status` 看到满屏已暂存
/// 的改动，外部挪动分支还会让回滚再付一遍全量哈希（第三轮独立 review）。
///
/// # 它自己也拿 `index.lock`
///
/// `git update-index --refresh` 从开始到写回全程持有 `index.lock`，这段时间别的 git
/// 写操作会撞锁——这是填 stat 本身的代价，用户自己跑一次 `git status` 也一样，挪到哪里
/// 都免不了，只能让它少哈希（这正是沿用 stat 的意义）。拿不到锁时它直接失败，只是
/// 这次没刷。stat 只关乎快慢，不关乎对错，所以失败只记 warning、不让调用方失败。
pub fn refresh_index_stat(repo_root: &str) {
    if let Err(e) = run_git(repo_root, &["update-index", "-q", "--refresh"]) {
        log::warn!("刷新索引 stat 失败，之后第一次 status 会慢：{}", e.message);
    }
}

/// 生成一份 `target` 树的临时索引，**沿用真实索引里没变的条目的 stat**。
///
/// # 为什么不能只从空索引 `read-tree`
///
/// 从空索引读出来的条目 ctime / mtime / size 全是 0。git 与 libgit2 都只能逐个读
/// 文件哈希来判断「没改」——2026-10-28 现场一万五千个文件 `git status` 冷缓存 53 秒，
/// 而 libgit2 只读不回写，客户端每次刷新都要重来一遍，Local Changes 长时间刷不出来。
/// 每次同步都会走到这里，等于每次同步都把这个慢重新造一遍。
///
/// # 复制真实索引 + `read-tree -i -m`
///
/// 单树合并：内容与 `target` 相同的条目原样保留（连同 stat），变了的条目换成新
/// blob、stat 清零——旧 stat 对新内容无效，沿用它就是把新内容当成旧内容。变了的
/// 条目由调用方在流程走完后调 [`refresh_index_stat`] 回填。2026-10-30 实测（probe-readtree.sh）：
///
/// ```text
/// read-tree -m      → 换掉的条目在工作区有未暂存改动时拒绝：
///                     Entry 'b.txt' not uptodate. Cannot merge.（退出 128）
/// read-tree -i -m   → 不对照工作区；a / c 保留 stat，b 清零
/// ```
///
/// 同步把服务器改动合进一个本地也改过的文件，正是 `-m` 拒绝的形态，所以必须带
/// `-i`。它也不动磁盘（没有 `-u`），与原来的做法一样只写索引。真实索引不存在时
/// git 把 `GIT_INDEX_FILE` 当成空索引，`-i -m` 照常可用（实测），不用另走一条分支。
///
/// # 复制必须保留 mtime
///
/// git 判「racily clean」靠比较条目 mtime 与**索引文件自己的** mtime。复制出来的
/// 文件若拿到「现在」的 mtime，原本该被当成可疑、要重新哈希的条目就会被当成干净的。
/// `std::fs::copy` 在 Windows 上保留 mtime、在 Unix 上不保留，所以显式设回去。
///
/// # 退路
///
/// stat 只关乎快慢，不关乎对错，这一步失败不能让同步失败：换一份**新的**临时索引
/// 从空生成（不去删失败的那份——删不掉的话又是一个失败点，它的 `Drop` 会尽力清理）。
/// 目前没有已知能让它失败而守卫放行的输入：冲突条目会先被 `diff-index --cached` 的
/// 守卫挡下。所以这条退路是防御性的，测试覆盖不到。
fn build_index_keeping_stat(repo_root: &str, index: &Path, target: &str) -> Result<TempIndex> {
    match merge_onto_copy(repo_root, index, target) {
        Ok(idx) => Ok(idx),
        Err(e) => {
            log::warn!("沿用 stat 生成索引失败，退回从空索引生成：{}", e.message);
            let idx = TempIndex::empty(repo_root)?;
            idx.git(repo_root, &["read-tree", target])?;
            Ok(idx)
        }
    }
}

fn merge_onto_copy(repo_root: &str, index: &Path, target: &str) -> Result<TempIndex> {
    let idx = TempIndex::empty(repo_root)?;
    if index.is_file() {
        copy_with_mtime(index, idx.path())?;
    }
    idx.git(repo_root, &["read-tree", "-i", "-m", target])?;
    clear_entry_flags(repo_root, &idx)?;
    Ok(idx)
}

/// 清掉条目上的 skip-worktree / assume-unchanged 标志。
///
/// 2026-10-30 实测：`read-tree -i -m` 把 skip-worktree 留在**内容已变**的条目上，
/// assume-unchanged 也原样保留。同步之后紧接着 checkout / rebase 工作分支，带
/// skip-worktree 的路径不会被写到磁盘，分支内容与磁盘静默分叉（第二轮独立 review）。
/// 原来从空索引生成时这些标志每次都被清掉，同步流程依赖的正是那个形状，这里还原它。
///
/// `ls-files -v` 的标记：`S` / `s` = skip-worktree，小写 = assume-unchanged。两个
/// `--no-*` 选项**必须分两次**：实测写在同一条命令里只有后一个生效。路径走 stdin，
/// 数量可能成千上万（sparse checkout），放命令行会撞上 Windows 的长度上限。
fn clear_entry_flags(repo_root: &str, idx: &TempIndex) -> Result<()> {
    let listing = idx.listing(repo_root, ListAs::Flags)?;
    let (skipped, assumed) = parse_entry_flags(&listing);
    for (flag, paths) in [
        ("--no-skip-worktree", skipped),
        ("--no-assume-unchanged", assumed),
    ] {
        // 空列表不发命令：不让 git 去解释一个空的路径输入（AGENTS.md §6.2）
        if paths.is_empty() {
            continue;
        }
        let mut stdin = paths.join("\0").into_bytes();
        stdin.push(0);
        idx.git_stdin(repo_root, &["update-index", "-z", flag, "--stdin"], &stdin)?;
    }
    Ok(())
}

/// 要哪一种 `ls-files` 列表。
#[derive(Debug, Clone, Copy)]
pub(crate) enum ListAs {
    /// `ls-files -z`
    Plain,
    /// `ls-files -v -z`（带 skip-worktree / assume-unchanged 标记）
    Flags,
    /// `ls-files --stage -z`
    Stage,
}

/// `index_file` 的 `ls-files` 列表，与 `GIT_INDEX_FILE=<index_file> git ls-files …` 逐字节相同。
/// 先走 libgit2（日志 `2026-11-16-follow-git-inproc-reads-decisions.md` T3），它不接的形状
/// （split / sparse index、有未合并条目……）退回 git。`index_file` 必须是绝对路径。
pub(crate) fn index_listing(repo_root: &str, index_file: &Path, how: ListAs) -> Result<String> {
    use crate::engine::git_read as gr;
    let args: &[&str] = match how {
        ListAs::Plain => &["ls-files", "-z"],
        ListAs::Flags => &["ls-files", "-v", "-z"],
        ListAs::Stage => &["ls-files", "--stage", "-z"],
    };
    gr::or_cli(
        "列索引",
        || {
            let records = gr::index_records(repo_root, index_file)?;
            match how {
                ListAs::Plain => gr::ls_files(&records),
                ListAs::Flags => gr::ls_files_v(&records),
                ListAs::Stage => gr::ls_files_stage(&records),
            }
        },
        || {
            let p = index_file.to_string_lossy().to_string();
            run_git_env(repo_root, args, &[("GIT_INDEX_FILE", &p)])
        },
    )
}

/// 解析 `ls-files -v -z`：`(skip-worktree 的路径, assume-unchanged 的路径)`。标记含义见
/// [`clear_entry_flags`]。
pub(crate) fn parse_entry_flags(listing: &str) -> (Vec<&str>, Vec<&str>) {
    let (mut skipped, mut assumed) = (Vec::new(), Vec::new());
    for rec in listing.split('\0') {
        let Some((tag, path)) = rec.split_once(' ') else {
            continue;
        };
        if tag.eq_ignore_ascii_case("s") {
            skipped.push(path);
        }
        if tag.chars().all(|c| c.is_ascii_lowercase()) {
            assumed.push(path);
        }
    }
    (skipped, assumed)
}

pub(crate) fn copy_with_mtime(from: &Path, to: &Path) -> Result<()> {
    std::fs::copy(from, to)?;
    let mtime = std::fs::metadata(from)?.modified()?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(to)?
        .set_modified(mtime)?;
    Ok(())
}

pub fn git_dir(repo_root: &str) -> Result<PathBuf> {
    crate::engine::git_read::git_dir(repo_root)
}

/// 基线 commit 里那一行权威记账（spec §6.4.1）。
#[derive(Debug, Clone, PartialEq)]
pub struct Trailer {
    /// **Repository Root**，不是某个工作副本的 URL。
    ///
    /// 白名单可能分布在同一个仓库的多个嵌套工作副本里，各自 URL 不同，没有哪一个
    /// 能代表整体；`Repository Root` + `uuid` 对它们是共有的（spec §6.4.1）。
    pub url: String,
    /// 记账单位 N，取自 `nodeRevs`（不是 `svn info .` 的 revision）。
    pub rev: u64,
    /// 仓库 UUID。URL 会因代理 / 镜像 / `http` 与 `https` 写法不同而不可靠，
    /// UUID 是仓库身份的唯一可靠依据（spec §6.2.1）。
    pub uuid: String,
}

/// 格式化成 `git svn` 的原生 trailer 行。
///
/// 沿用 `git svn` 的格式而不是自定义 `Svn-Rev:`：UUID 白送、
/// `git log --grep=^git-svn-id` 这个标准用法照常可用、将来真要迁移时有现成锚点
/// （spec §6.4.1）。
pub fn format_trailer(t: &Trailer) -> String {
    format!("git-svn-id: {}@{} {}", t.url, t.rev, t.uuid)
}

/// 从 commit message 里读回 trailer；读不出来就是 `None`。
///
/// 对应 spec §6.4.1 的正则 `^git-svn-id: (\S+)@(\d+) ([0-9a-fA-F-]+)$`。
/// **三个字段缺一不可，解析失败即视为该 commit 不是 baseline——不猜、不部分接受。**
/// 手写而不是引 `regex`：只为这一条式子加一个 crate 不划算（`AGENTS.md` §1.2）。
///
/// # 两处容易写错的地方
///
/// - **取最后一个 `@`**。`svn+ssh://user@host/repo` 是完全正常的 URL，
///   按第一个 `@` 切会把 rev 读成 `host/repo@12346`，整条基线被判成「不是 baseline」。
/// - **行尾可能有 `\r`**。message 经不同工具往返时会带上 CR，正则的 `$` 对不上
///   就凭空少一条基线。这里先 `trim_end` 再判。
pub fn parse_trailer(message: &str) -> Option<Trailer> {
    for raw in message.lines() {
        let Some(rest) = raw.trim_end().strip_prefix("git-svn-id: ") else {
            continue;
        };
        // `<url>@<rev> <uuid>`：uuid 前只有一个空格，且 `$` 锚定意味着它后面
        // 不能再有别的东西——所以按第一个空格切，右边整段都必须是 uuid。
        let (left, uuid) = rest.split_once(' ')?;
        if uuid.is_empty() || !uuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            return None;
        }
        // `(\S+)` 是贪婪的，等价于取**最后一个** `@`
        let (url, rev) = left.rsplit_once('@')?;
        if url.is_empty() || url.chars().any(char::is_whitespace) {
            return None;
        }
        return Some(Trailer {
            url: url.to_string(),
            rev: rev.parse::<u64>().ok()?,
            uuid: uuid.to_string(),
        });
    }
    None
}

fn baseline_ref() -> String {
    format!("refs/heads/{BASELINE_BRANCH}")
}

/// 用 `TREE` 建一个基线 commit，**不动任何 ref**。
///
/// - `parent`：首个基线传 `None`（无父提交）；其余入口按各自流程的定义传。
///
/// 与 [`move_baseline_ref`] 分开，是因为 `sync_in` 的 S7 要在两步之间落一次
/// journal（spec §7.6 `publishing-baseline`：创建 commit 前记录 captureTree，
/// 移动 ref 前再记录 newBaselineOid）。崩在两步之间时，重开就知道「commit 已建、
/// ref 未动」，只补 update-ref，不重建另一个 commit。
///
/// 计划 Task 5 起收 [`BaseMap`]：重建、初始化与 S7 都可能录出混合基线。单值时
/// message 与改造前逐字节相同（`format_message` 的单值分支）。
pub fn create_baseline_commit(
    repo_root: &str,
    tree: &str,
    parent: Option<&str>,
    map: &BaseMap,
) -> Result<String> {
    create_baseline_commit_with(repo_root, tree, parent, map, &[], None)
}

impl From<&Trailer> for BaseMap {
    /// 旧格式的单值记账。
    fn from(t: &Trailer) -> Self {
        BaseMap::single(t.url.clone(), t.uuid.clone(), t.rev)
    }
}

/// 交付录的基线额外记的那一行：真正提交出去的 revision。
pub(crate) const DELIVERED_REV_KEY: &str = "Delivered-Rev:";

/// 读回 `Delivered-Rev: N`；不是交付录的基线就是 `None`。逐行完整匹配，与 `parse_trailer` 同样先去行尾 `\r`。
pub fn parse_delivered_rev(message: &str) -> Option<u64> {
    message.lines().find_map(|raw| {
        raw.trim_end()
            .strip_prefix(DELIVERED_REV_KEY)
            .and_then(|r| r.trim().parse::<u64>().ok())
    })
}

/// 用 `TREE` 建一个记账为 `map` 的基线 commit，**不动任何 ref**。
///
/// - `summary_extra`：混合基线首行之后的说明行（见 [`format_message`]）
/// - `delivered_rev`：交付时多记一行 `Delivered-Rev: N`。trailer 记的是 D6 更新到的
///   revision；交付之后同事紧跟着提交时它是同事的，只靠它就分不清哪个 revision
///   才是这次交付（2026-10-16 review）。单值时 `git-svn-id` 仍放最后一行。
pub fn create_baseline_commit_with(
    repo_root: &str,
    tree: &str,
    parent: Option<&str>,
    map: &BaseMap,
    summary_extra: &[String],
    delivered_rev: Option<u64>,
) -> Result<String> {
    if map.entry_count() > MAX_MAP_ENTRIES {
        return Err(GitError::new(
            "svn_map_too_large",
            format!(
                "基线映射有 {} 条，超过上限 {MAX_MAP_ENTRIES}，不录这个基线。",
                map.entry_count()
            ),
        ));
    }
    let msg = format_message(map, summary_extra, delivered_rev);
    // 写之前先自己读一遍：记账读不回来的基线看起来完全正常，却会让之后每一次
    // 失同步判定都判成「不是基线」。在这里失败，好过录出一个读不懂的基线。
    if parse_message(&msg).as_ref() != Some(map) || parse_delivered_rev(&msg) != delivered_rev {
        return Err(GitError::new(
            "svn_map_unreadable",
            "基线记账格式化之后读不回原值（仓库根 URL 或 UUID 的形状不对？），不录这个基线。",
        ));
    }

    // message 走 `-F <文件>`，不走 `-m`：Windows 命令行上限约 32K 字符，映射有几百条
    // 路径就会超；文件按字节原样读入，UTF-8 往返无损（W27）。也不走 `-F -`（stdin）：
    // `run_git` 的子进程 stdin 是 null，会立刻读到 EOF、产出 message 为空的 commit，
    // 基线丢掉记账且不报错。文件放 `.git/` 下，不会出现在工作目录里被 TortoiseSVN 看见。
    let file = TempFile::create(unique_git_dir_path(repo_root, "msg")?, msg.as_bytes())?;
    // git 在 repo_root 下运行，相对路径会被它按 repo_root 再解析一次，所以要绝对路径
    let abs = if file.path.is_absolute() {
        file.path.clone()
    } else {
        std::env::current_dir()?.join(&file.path)
    };
    let abs = abs.to_str().ok_or_else(|| {
        GitError::new(
            "svn_baseline",
            format!("临时 message 文件路径不是合法的 UTF-8：{}", abs.display()),
        )
    })?;
    let mut args: Vec<&str> = vec!["commit-tree", tree];
    if let Some(p) = parent {
        args.push("-p");
        args.push(p);
    }
    args.push("-F");
    args.push(abs);
    let oid = run_git(repo_root, &args)?.trim().to_string();
    // `file` 在这里离开作用域被删；上面任何一步 `?` 早退也一样
    drop(file);
    Ok(oid)
}

/// **以旧 OID 作比较条件**把基线分支移到 `oid`。
///
/// - `expected_old`：调用方读到的基线当前值。`None` 表示「这个 ref 现在不该存在」。
///
/// # 为什么非得带旧值
///
/// 并发的第二个 mygitclient 进程、或用户在 IDE / 命令行里手工动了
/// `svn/base`，都可能发生在「读取 → 核对 → 录制」与「发布」之间。无条件覆盖
/// 等于**悄悄丢掉**那一次录制，而且两边都不报错。
///
/// 这里先自己读一次再比对，而不是只靠 `update-ref` 的报错：
/// 这样常见情况能给出一条说得清的中文错误（`svn_baseline_moved` + 两个 OID），
/// 而不是把 git 的英文 `cannot lock ref` 原样丢给用户。`update-ref` 那一层仍然
/// 带着旧值，负责兜住这两步之间的窄竞态。
pub fn move_baseline_ref(repo_root: &str, oid: &str, expected_old: Option<&str>) -> Result<()> {
    let current = read_baseline(repo_root)?;
    if current.as_deref() != expected_old {
        return Err(moved_error(expected_old, current.as_deref()));
    }
    let old = expected_old.unwrap_or(ZERO_OID);
    run_git(repo_root, &["update-ref", &baseline_ref(), oid, old]).map_err(|e| {
        // 走到这里说明上面那次读取之后、这一行之前有人动了 ref。仍然归成
        // 「基线被挪走了」，但把 git 的原话带上，免得掩盖掉别的失败原因
        // （比如 ref 目录不可写）。
        GitError::new(
            "svn_baseline_moved",
            format!(
                "更新基线分支失败——发布前的一瞬间它被别人改了。\
                 已经建好的 commit 是 {oid}（对象还在，没有丢）。git 原话：{}",
                e.message
            ),
        )
    })?;
    Ok(())
}

/// 建 commit 并发布。`init_hybrid` 与 `rebuild_baseline` 用它，行为与拆分前逐字相同：
/// 先比对旧值，比对不过就不建 commit。
pub fn publish_baseline(
    repo_root: &str,
    tree: &str,
    parent: Option<&str>,
    map: &BaseMap,
    expected_old: Option<&str>,
) -> Result<String> {
    let current = read_baseline(repo_root)?;
    if current.as_deref() != expected_old {
        return Err(moved_error(expected_old, current.as_deref()));
    }
    let oid = create_baseline_commit(repo_root, tree, parent, map)?;
    move_baseline_ref(repo_root, &oid, expected_old)?;
    Ok(oid)
}

/// 基线分支现在指着谁；不存在返回 `None`。
pub(crate) fn read_baseline(repo_root: &str) -> Result<Option<String>> {
    // 「ref 不存在」才是 None。**ref 损坏不能算进来**：当成「不存在」会让我们以为这是首个
    // 基线，然后覆盖掉一段真实历史。同一个坑 1a 在 `engine::ops::head_is_unborn` 上踩过一次。
    // `git_read::resolve` 只把 NotFound 一类当成没有，损坏照样报错（`tests/git_read.rs`）
    crate::engine::git_read::resolve(repo_root, &baseline_ref()).map_err(|e| {
        GitError::new(
            "svn_baseline",
            format!(
                "读取基线分支 {} 失败（{}）。\
                 这不是「基线不存在」，更可能是 ref 损坏；\
                 当成不存在会覆盖掉一段真实历史，所以这里直接报错。",
                baseline_ref(),
                e.message.trim()
            ),
        )
    })
}

fn moved_error(expected: Option<&str>, actual: Option<&str>) -> GitError {
    let want = expected.unwrap_or("（不存在）");
    let got = actual.unwrap_or("（不存在）");
    GitError::new(
        "svn_baseline_moved",
        format!(
            "基线分支在本次录制期间被改动过：开始时是 {want}，现在是 {got}。\
             继续写入会悄悄丢掉那一次改动，所以这里停下。\
             请重新读取当前状态后再录一次。"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::copy_with_mtime;
    use std::time::{Duration, SystemTime};

    /// 复制出来的临时索引必须带着原索引的 mtime：git 拿索引文件自己的 mtime 判
    /// racily clean，变成「现在」会让本该重新哈希的条目被当成干净的
    /// （`std::fs::copy` 在 Unix 上不保留 mtime，Windows 上保留，两边都要成立）。
    #[test]
    fn the_copy_keeps_the_source_mtime() {
        let dir = tempfile::TempDir::new().unwrap();
        let (from, to) = (dir.path().join("index"), dir.path().join("copy"));
        std::fs::write(&from, b"DIRC").unwrap();
        let past = SystemTime::now() - Duration::from_secs(3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&from)
            .unwrap()
            .set_modified(past)
            .unwrap();

        copy_with_mtime(&from, &to).unwrap();

        assert_eq!(std::fs::read(&to).unwrap(), b"DIRC");
        assert_eq!(
            std::fs::metadata(&to).unwrap().modified().unwrap(),
            std::fs::metadata(&from).unwrap().modified().unwrap()
        );
    }
}
