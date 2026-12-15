//! 跟进冲突时，冲突文件能不能直接用磁盘上的内容（设计 `2026-11-25-follow-resolve-with-disk.md`
//! §6、§11）。
//!
//! 场景：同一处冲突已经在 TortoiseSVN 里解决过（update 时 SVN 报冲突，用户合好、标了 Resolved），
//! 磁盘上就是想要的结果。重放把分支上的提交放到新基线上时，这个文件又冲突了；这里判断「把重放的
//! 结果直接换成磁盘内容」是否安全。
//!
//! # 危险的方向
//!
//! 把不该进提交的内容带进去：合并之后又在别处手改、还没提交的内容。所以除了「磁盘上没有冲突标记」，
//! 还要求冲突块以外的部分与 git 自己合出来的结果逐行一致。冲突块内部混着的未提交改动分不出来，
//! 由冲突框里的外部对比交给人看。
//!
//! 判不准的一律按不能用：只是退回手动跟进（git 与 SVN 的合并算法划的冲突块可能不同，这类假阴性
//! 可以接受）。
//!
//! # 为什么不用 merge-tree 的冲突树当模板
//!
//! 冲突树按用户的 `merge.conflictStyle`（diff3 / zdiff3 多一段 `|||||||`）和 `conflict-marker-size`
//! 属性写标记，标签是 OID，文件内容里也可能有形似标记的行。这里对 stage 1/2/3 用
//! `git merge-file -p --object-id` 重新合一次（git ≥ 2.43，跟进本来就要求 2.43），钉住两段式、
//! 用带 OID 的唯一标签，按标签切冲突块。
//!
//! 只读 git 对象与磁盘；唯一的写入是把磁盘内容写成 blob（`hash-object -w`），之后拼树要用它。

use crate::engine::git_cli::{
    run_git, run_git_bytes, run_git_code_bytes, run_git_stdin, run_git_stdin_bytes,
};
use crate::engine::git_read;
use crate::engine::svn_replay::{entries_at, ConflictStage, ReplayCodes, Resolution};
use crate::error::{GitError, Result};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// 超过这个大小不做逐行核对。
const MAX_BYTES: u64 = 8 * 1024 * 1024;

/// 一个冲突文件的结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskCheck {
    /// 能用：磁盘内容已经写成 blob，mode 取两边一致的那个。
    Usable(Resolution),
    /// 不能用，写给用户看的原因。
    Refused(String),
}

/// `files`：冲突文件 → merge-tree 给的 stage 条目（[`crate::engine::svn_replay::ReplayOutcome::Conflict`]）。
/// `scope..head` 是分支在基线之后的提交（数「有几个提交改过它」用）。
///
/// 每个文件都有结论；核对本身出错（文件被独占锁住之类）也只是「不能用」，写明原因。
pub fn check_disk(
    repo: &str,
    scope: &str,
    head: &str,
    files: &BTreeMap<String, Vec<ConflictStage>>,
) -> BTreeMap<String, DiskCheck> {
    let mut out = BTreeMap::new();
    // 过了前几条、要读磁盘的：(路径, mode, stage 1, 2, 3)
    let mut pending: Vec<(String, String, String, String, String)> = Vec::new();
    for (path, stages) in files {
        match precheck(repo, scope, head, path, stages) {
            Ok(Ok(p)) => pending.push(p),
            Ok(Err(why)) => {
                out.insert(path.clone(), DiskCheck::Refused(why));
            }
            Err(e) => {
                out.insert(path.clone(), failed(&e));
            }
        }
    }
    if pending.is_empty() {
        return out;
    }
    let blobs = match hash_disk(repo, pending.iter().map(|p| p.0.as_str())) {
        Ok(b) => b,
        Err(e) => {
            for p in pending {
                out.insert(p.0, failed(&e));
            }
            return out;
        }
    };
    for ((path, mode, s1, s2, s3), disk) in pending.into_iter().zip(blobs) {
        let verdict = match judge(repo, &disk, &s1, &s2, &s3) {
            Ok(None) => DiskCheck::Usable(Resolution { mode, blob: disk }),
            Ok(Some(why)) => DiskCheck::Refused(why),
            Err(e) => failed(&e),
        };
        out.insert(path, verdict);
    }
    out
}

fn failed(e: &GitError) -> DiskCheck {
    DiskCheck::Refused(format!("核对时出错：{}", e.message.trim()))
}

type Pending = (String, String, String, String, String);

/// 只看对象与文件元数据的几条。`Ok(Err(原因))` 是不能用。
fn precheck(
    repo: &str,
    scope: &str,
    head: &str,
    path: &str,
    stages: &[ConflictStage],
) -> Result<std::result::Result<Pending, String>> {
    if stages.is_empty() {
        return Ok(Err("不是同一处内容的冲突".into()));
    }
    let at = |n: u8| stages.iter().find(|s| s.stage == n);
    let (s1, s2, s3) = match (at(1), at(2), at(3)) {
        (Some(a), Some(b), Some(c)) => (a, b, c),
        (_, None, _) => return Ok(Err("SVN 上删除了这个文件，不是同一处内容的冲突".into())),
        (_, _, None) => return Ok(Err("你的提交删除了这个文件，不是同一处内容的冲突".into())),
        (None, ..) => return Ok(Err("两边各自新建了这个文件，不是同一处内容的冲突".into())),
    };
    let regular = |m: &str| m == "100644" || m == "100755";
    if ![s1, s2, s3].iter().all(|s| regular(&s.mode)) {
        return Ok(Err("不是普通文件（符号链接或子模块）".into()));
    }
    if s2.mode != s3.mode {
        return Ok(Err("两边的文件权限也不一样（可执行位）".into()));
    }
    // 线性历史（重放的前提）上按路径数提交就是「改过它的提交」
    let n: usize = run_git(
        repo,
        &[
            "--literal-pathspecs",
            "rev-list",
            "--count",
            &format!("{scope}..{head}"),
            "--",
            path,
        ],
    )?
    .trim()
    .parse()
    .map_err(|_| GitError::new("svn_follow_disk", "git rev-list --count 的输出读不懂"))?;
    if n > 1 {
        return Ok(Err(format!(
            "分支上有 {n} 个提交改过它，磁盘内容只有一份，分不出该归到哪个提交"
        )));
    }
    match Path::new(repo).join(path).symlink_metadata() {
        Ok(m) if m.is_file() => {
            if m.len() > MAX_BYTES {
                return Ok(Err("文件太大（超过 8 MB），不做逐行核对".into()));
            }
        }
        _ => return Ok(Err("磁盘上没有这个文件".into())),
    }
    Ok(Ok((
        path.to_string(),
        s3.mode.clone(),
        s1.oid.clone(),
        s2.oid.clone(),
        s3.oid.clone(),
    )))
}

/// 磁盘内容写成 blob：`--stdin-paths` 逐个按路径走与 `git add` 相同的过滤器（换行符规则）。
/// 必须带 `-w`：拼树时要用这个 blob（设计 §11 第 1 条）。
fn hash_disk<'a>(repo: &str, paths: impl Iterator<Item = &'a str>) -> Result<Vec<String>> {
    let paths: Vec<&str> = paths.collect();
    let input: String = paths.iter().map(|p| format!("{p}\n")).collect();
    let out = run_git_stdin(
        repo,
        &["hash-object", "-w", "--stdin-paths"],
        input.as_bytes(),
    )?;
    let blobs: Vec<String> = out.lines().map(|l| l.trim().to_string()).collect();
    if blobs.len() != paths.len() {
        return Err(GitError::new(
            "svn_follow_hash_failed",
            "git hash-object 的输出行数对不上",
        ));
    }
    Ok(blobs)
}

/// 读内容之后的几条。`Ok(None)` 是能用。
fn judge(repo: &str, disk: &str, s1: &str, s2: &str, s3: &str) -> Result<Option<String>> {
    let read = |oid: &str| run_git_bytes(repo, &["cat-file", "blob", oid]);
    let mine = read(disk)?;
    let svn = read(s2)?;
    let theirs = read(s3)?;
    if [&mine, &svn, &theirs].iter().any(|b| b.contains(&0)) {
        return Ok(Some("二进制文件，没法逐行核对".into()));
    }
    if has_conflict_markers(&mine) {
        return Ok(Some("磁盘上还有冲突标记".into()));
    }
    if disk == s3 {
        return Ok(Some(
            "磁盘上还是你提交里的版本，SVN 那边的改动不在磁盘上".into(),
        ));
    }
    if disk == s2 {
        return Ok(Some(
            "磁盘上就是 SVN 的新版本：等于在 SVN 里放弃了你对这个文件的改动，这一版不支持直接用它跟进"
                .into(),
        ));
    }
    Ok(match remerge(repo, s2, s1, s3)? {
        Remerged::Clean(_) => Some("git 重新合并这个文件时没有冲突，和重放的结果对不上".into()),
        Remerged::Conflict(t) => match t.outside_matches(&mine) {
            Some(true) => None,
            Some(false) => {
                Some("冲突处以外还有别的改动（合并之后又改过，或者少了 SVN 的改动）".into())
            }
            None => Some("核对时出错：读不懂 git 重新合并的结果".into()),
        },
    })
}

/// [`remerge`] 的结果。
enum Remerged {
    /// 没有冲突：合并结果。
    Clean(Vec<u8>),
    Conflict(Template),
}

/// 带冲突标记的合并结果，标记行是带 OID 的唯一标签（见模块注释）。
struct Template {
    body: Vec<u8>,
    open: String,
    close: String,
}

impl Template {
    /// `content` 在冲突块以外是否与合并结果逐行一致（[`outside_hunks_match`]）。
    fn outside_matches(&self, content: &[u8]) -> Option<bool> {
        outside_hunks_match(
            &self.body,
            content,
            self.open.as_bytes(),
            self.close.as_bytes(),
        )
    }
}

/// `git merge-file -p --object-id <ours> <base> <theirs>`，钉住两段式标记（冲突框的磁盘核对与
/// F2 ① 的核对共用）。
fn remerge(repo: &str, ours: &str, base: &str, theirs: &str) -> Result<Remerged> {
    let open = format!("jkk-ours-{ours}");
    let close = format!("jkk-theirs-{theirs}");
    let (code, body) = run_git_code_bytes(
        repo,
        &[
            "-c",
            "merge.conflictStyle=merge",
            "merge-file",
            "-p",
            "--object-id",
            "-L",
            &open,
            "-L",
            "jkk-base",
            "-L",
            &close,
            ours,
            base,
            theirs,
        ],
    )?;
    match code {
        0 => Ok(Remerged::Clean(body)),
        // 冲突个数（git 封顶 127）
        1..=127 => Ok(Remerged::Conflict(Template {
            body,
            open: format!("<<<<<<< {open}"),
            close: format!(">>>>>>> {close}"),
        })),
        _ => Err(GitError::new(
            "svn_follow_disk",
            format!("git merge-file 退出 {code}"),
        )),
    }
}

/// [`supersede_safe`] 的结论。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SupersedeCheck {
    /// 可以换的路径。提交没改过的也在里面：换不换一样，留着给后面的提交继承。
    pub safe: BTreeSet<String>,
    /// 提交改过、却不换的路径：核对没通过、核对不了，或者更早的提交在这条路径上已经没通过。
    pub refused: BTreeSet<String>,
}

/// 判二进制只看开头这么多字节（与 git 的 `buffer_is_binary` 相同）。
const BINARY_PROBE: usize = 8000;

/// F2 ①（自己更晚用 TortoiseSVN 提交过的路径取 SVN 版本）换之前的核对（2026-11-26 使用报告第 6.2 节，
/// 计划 `2026-11-27-follow-mark-gap-and-supersede-check.md` Task 2）。
///
/// 换掉的是提交 `commit` 对这个文件的改动：重放时它等于没改过，文件取新基线的版本。只有改动已经
/// 全在 SVN 版本里时这才不丢东西。以 `parent` 的版本为合并基础、新基线的版本为 ours、`commit` 的
/// 版本为 theirs 合一次：
///
/// - 干净：合并结果必须等于 SVN 版本。不等说明 `commit` 有改动不在 SVN 上（TortoiseSVN 只提交了一部分）
/// - 有冲突：SVN 版本在冲突块以外必须与合并结果逐行一致（与冲突框的磁盘核对同一套方法）。冲突块
///   内部分不清，按「SVN 版本是最终版」放行，这是 F2 ① 原本的前提（中间版本 W10-R2）
///
/// 不通过就不换，`commit` 照常重放：干净就保留改动，冲突就进冲突框，都不会静默丢。
///
/// `blocked`：更早的提交在这些路径上没通过、照常重放了。这个提交也不能换：前面的改动重放上去之后，
/// 再把这个提交的改动（比如删掉前面加的一行）换掉，等于把用户删掉的内容又带回来（独立 review 第 1 条）。
///
/// 直接放行的几种：两边已经相同、有一边删了文件或不是普通文件（整个文件的操作，不存在只提交一部分）、
/// 二进制（TortoiseSVN 只能整个提交）。不放行：带 UTF-16 / UTF-32 BOM 的文本（字节里有 NUL，逐行核对
/// 不了，又不是二进制）、超过 8 MB 的文本、核对时出错。
///
/// `entries` 是 [`SupersedeEntries::read`] 读好的三份树条目；`blobs` 是整次核对共用的 blob 缓存
/// （[`SupersedeBlobs::preload`]），缓存里没有的照旧单个读。
pub fn supersede_safe(
    repo: &str,
    commit: &str,
    entries: &SupersedeEntries,
    paths: &BTreeSet<String>,
    blocked: &BTreeSet<String>,
    blobs: &mut SupersedeBlobs,
) -> SupersedeCheck {
    let mut out = SupersedeCheck::default();
    for p in paths {
        let (svn, base, mine) = match pre_check(entries, p, blocked.contains(p)) {
            Pre::Safe => {
                out.safe.insert(p.clone());
                continue;
            }
            Pre::Refused => {
                out.refused.insert(p.clone());
                continue;
            }
            Pre::Untouched => continue,
            Pre::Check { svn, base, mine } => (svn, base, mine),
        };
        let verdict = (|| {
            let base = match base {
                Some(b) => b.to_string(),
                None => blobs.empty_blob(repo)?,
            };
            supersede_ok(repo, svn, &base, mine, blobs)
        })();
        let short = crate::engine::svn_util::short(commit);
        match verdict {
            Ok(true) => {
                out.safe.insert(p.clone());
            }
            Ok(false) => {
                log::info!("F2 ①：{short} 对 {p} 的改动不全在 SVN 版本里，不换，照常重放");
                out.refused.insert(p.clone());
            }
            // 一个文件核对不了，不连累别的文件
            Err(e) => {
                log::warn!(
                    "F2 ①：核对 {short} 对 {p} 的改动时出错，不换：{}",
                    e.message
                );
                out.refused.insert(p.clone());
            }
        }
    }
    out
}

/// [`supersede_safe`] 要比的三份树条目（只含 `paths`）：提交、父提交、新基线。路径 → (mode, blob)。
pub struct SupersedeEntries {
    commit: BTreeMap<String, (String, String)>,
    parent: BTreeMap<String, (String, String)>,
    new_base: BTreeMap<String, (String, String)>,
}

impl SupersedeEntries {
    /// 进程内读（[`entries_at`]），读不了时交回 git 命令。
    pub fn read(
        repo: &str,
        commit: &str,
        parent: &str,
        new_base: &str,
        paths: &BTreeSet<String>,
        codes: &ReplayCodes,
    ) -> Result<Self> {
        Ok(Self {
            commit: entries_at(repo, commit, paths, codes)?,
            parent: entries_at(repo, parent, paths, codes)?,
            new_base: entries_at(repo, new_base, paths, codes)?,
        })
    }
}

/// 一条路径不读 blob 就有的结论，或者要核对的三个 blob。[`supersede_safe`] 与预读
/// （[`SupersedeBlobs::preload`]）共用这一份判法：各写一份的话，改了一边，预读就读错了 blob。
enum Pre<'a> {
    Safe,
    Refused,
    /// 被挡住、这个提交又没改它：既不放进 `safe`，也不放进 `refused`。
    Untouched,
    /// `base` 为 `None`：父提交里没有这个文件，合并基础是空 blob。
    Check {
        svn: &'a str,
        base: Option<&'a str>,
        mine: &'a str,
    },
}

fn pre_check<'a>(e: &'a SupersedeEntries, p: &str, blocked: bool) -> Pre<'a> {
    let regular = |e: &(String, String)| e.0 == "100644" || e.0 == "100755";
    let (c, par, n) = (e.commit.get(p), e.parent.get(p), e.new_base.get(p));
    // 先看 blocked：这个提交没改它时也不能放回 `safe`，否则之后的提交又能换它了
    if blocked {
        return if c != par {
            Pre::Refused
        } else {
            Pre::Untouched
        };
    }
    if c == par {
        return Pre::Safe;
    }
    let (Some(c), Some(n)) = (c, n) else {
        return Pre::Safe;
    };
    if c.1 == n.1 || !regular(c) || !regular(n) || par.is_some_and(|e| !regular(e)) {
        return Pre::Safe;
    }
    Pre::Check {
        svn: &n.1,
        base: par.map(|e| e.1.as_str()),
        mine: &c.1,
    }
}

/// 预读最多读这么多字节的 blob 内容，超出的核对时照旧单个读。
///
/// 拍的数：12-02 那次 7 个文件都是几十 KB 的脚本；贴图、模型是二进制，超过 8 MB 时只读 SVN 那一份。
pub const PRELOAD_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// F2 ① 核对要读的 blob（计划 `2026-12-02-follow-speedup-2.md` §3.2）：一次 `supersede_plan` 共用一份。
///
/// 2026-12-02 现场 7 个文件的核对起了 28 个 `cat-file`（每个文件 1 个量大小 + 3 个读内容）。这里先用
/// 一个 `--batch-check` 量全部大小、一个 `--batch` 读全部内容，核对时先查缓存。只是提速：预读出错、
/// 对象不存在、超过上限的都不进缓存，核对时照旧单个读、照原样报错，结论与原来逐字节相同。
///
/// 仍然只走 git 命令（理由见 [`supersede_ok`]）。`--batch` 与 `cat-file blob`、`--batch-check` 一样认
/// replace ref（2026-12-02 实测，决策日志 Task 2），三者读到的是同一份。
#[derive(Default)]
pub struct SupersedeBlobs {
    sizes: BTreeMap<String, u64>,
    contents: BTreeMap<String, Vec<u8>>,
    empty: Option<String>,
}

impl SupersedeBlobs {
    /// 按 `items`（每个提交的树条目与要核对的路径）预读。不看 `blocked`：多读几个不影响结论。
    pub fn preload(repo: &str, items: &[(&SupersedeEntries, &BTreeSet<String>)]) -> Self {
        Self::preload_within(repo, items, PRELOAD_MAX_BYTES)
    }

    /// 同 [`Self::preload`]，内容最多读 `max_bytes`（测试用小上限）。
    pub fn preload_within(
        repo: &str,
        items: &[(&SupersedeEntries, &BTreeSet<String>)],
        max_bytes: u64,
    ) -> Self {
        let mut me = Self::default();
        let mut checks: Vec<(&str, Option<&str>, &str)> = Vec::new();
        for (e, paths) in items {
            for p in paths.iter() {
                if let Pre::Check { svn, base, mine } = pre_check(e, p, false) {
                    checks.push((svn, base, mine));
                }
            }
        }
        // 新文件的合并基础是空 blob：先写进对象库，再和别的 blob 一样经 `cat-file` 读（有 replace ref
        // 时读到的与原来逐个读的一样，独立 review 第 6 条）。算不出来的那几组不预读，核对时照旧报错
        me.empty = if checks.iter().any(|(_, base, _)| base.is_none()) {
            hash_empty(repo)
                .map_err(|e| log::warn!("F2 ①：预读时算不出空 blob：{}", e.message))
                .ok()
        } else {
            None
        };
        let empty = me.empty.clone();
        let triples: Vec<[&str; 3]> = checks
            .iter()
            .filter_map(|(svn, base, mine)| Some([*svn, base.or(empty.as_deref())?, *mine]))
            .collect();
        let oids: Vec<&str> = triples
            .iter()
            .flatten()
            .copied()
            .collect::<BTreeSet<&str>>()
            .into_iter()
            .collect();
        if oids.is_empty() {
            return me;
        }
        match batch_sizes(repo, &oids) {
            Ok(s) => me.sizes = s,
            Err(e) => {
                log::warn!("F2 ①：预读 blob 时量不了大小，改为逐个读：{}", e.message);
                return me;
            }
        }
        // 与 `supersede_ok` 的读法相同：三个都不超过 8 MB 才读三个，否则只读 SVN 那一份
        let mut want: BTreeSet<&str> = BTreeSet::new();
        let mut total: u64 = 0;
        for t in &triples {
            let Some(sizes) = t
                .iter()
                .map(|o| me.sizes.get(*o).copied())
                .collect::<Option<Vec<u64>>>()
            else {
                continue;
            };
            // 一组里的 OID 可能相同（比如 SVN 版本与父版本相同）：去重之后再算字节数，否则同一份算两次
            let pick: BTreeSet<&str> = if sizes.iter().any(|n| *n > MAX_BYTES) {
                [t[0]].into_iter().collect()
            } else {
                t.iter().copied().collect()
            };
            let add: u64 = pick
                .iter()
                .filter(|o| !want.contains(*o))
                .map(|o| me.sizes[*o])
                .sum();
            if total + add > max_bytes {
                continue;
            }
            total += add;
            want.extend(pick);
        }
        if want.is_empty() {
            return me;
        }
        let want: Vec<&str> = want.into_iter().collect();
        let input: String = want.iter().map(|o| format!("{o}\n")).collect();
        let read = run_git_stdin_bytes(repo, &["cat-file", "--batch"], input.as_bytes())
            .and_then(|out| parse_batch(&out, &want));
        match read {
            // 与量出来的大小对不上的不收：判二进制、判 8 MB 都按大小来
            Ok(got) => {
                me.contents = got
                    .into_iter()
                    .filter(|(o, b)| me.sizes.get(o) == Some(&(b.len() as u64)))
                    .collect();
            }
            Err(e) => log::warn!("F2 ①：预读 blob 内容出错，改为逐个读：{}", e.message),
        }
        me
    }

    /// 空 blob（新文件的合并基础）。`merge-file --object-id` 要从对象库读它，所以要 `-w` 写进去；
    /// 它不是虚拟对象（2026-12-02 实测，没写过的空 blob `cat-file` 报 bad file）。一次核对只算一次。
    fn empty_blob(&mut self, repo: &str) -> Result<String> {
        if let Some(b) = &self.empty {
            return Ok(b.clone());
        }
        let b = hash_empty(repo)?;
        self.empty = Some(b.clone());
        Ok(b)
    }

    /// 缓存里 `oid` 的内容（测试核对预读真的命中了用）。
    #[doc(hidden)]
    pub fn cached(&self, oid: &str) -> Option<&[u8]> {
        self.contents.get(oid).map(Vec::as_slice)
    }
}

/// 把空 blob 写进对象库，返回它的 OID。
fn hash_empty(repo: &str) -> Result<String> {
    Ok(run_git_stdin(repo, &["hash-object", "-w", "--stdin"], b"")?
        .trim()
        .to_string())
}

/// 一次 `git cat-file --batch-check=%(objectsize)` 量 `oids` 的大小。不存在的对象（输出 `<名字> missing`）
/// 不收。
fn batch_sizes(repo: &str, oids: &[&str]) -> Result<BTreeMap<String, u64>> {
    let input: String = oids.iter().map(|o| format!("{o}\n")).collect();
    let out = run_git_stdin(
        repo,
        &["cat-file", "--batch-check=%(objectsize)"],
        input.as_bytes(),
    )?;
    let lines: Vec<&str> = out.lines().collect();
    if lines.len() != oids.len() {
        return Err(GitError::new(
            "svn_follow_disk",
            format!(
                "git cat-file --batch-check 回了 {} 行，问的是 {} 个对象",
                lines.len(),
                oids.len()
            ),
        ));
    }
    Ok(oids
        .iter()
        .zip(lines)
        .filter_map(|(o, l)| l.trim().parse::<u64>().ok().map(|n| (o.to_string(), n)))
        .collect())
}

/// 把 `git cat-file --batch` 的输出按请求的顺序切开：每个对象是一行 `<名字> <类型> <大小>`、内容、一个 LF；
/// 不存在的是一行 `<名字> missing`。
///
/// 按请求的顺序配对，不认头一行里的名字。只收 blob。格式不对就整个报错，调用方丢掉整份预读。
pub fn parse_batch(out: &[u8], oids: &[&str]) -> Result<BTreeMap<String, Vec<u8>>> {
    let bad = |why: &str| {
        GitError::new(
            "svn_follow_disk",
            format!("git cat-file --batch 的输出读不懂：{why}"),
        )
    };
    let mut rest = out;
    let mut got = BTreeMap::new();
    for oid in oids {
        let nl = rest
            .iter()
            .position(|b| *b == b'\n')
            .ok_or_else(|| bad("少了对象"))?;
        let header = std::str::from_utf8(&rest[..nl]).map_err(|_| bad("头一行不是文本"))?;
        rest = &rest[nl + 1..];
        match header.split(' ').collect::<Vec<_>>().as_slice() {
            [_, "missing"] | [_, "ambiguous"] => continue,
            [_, kind, size] => {
                let size: usize = size.parse().map_err(|_| bad("大小不是整数"))?;
                if rest.len() <= size || rest[size] != b'\n' {
                    return Err(bad("内容长度与大小对不上"));
                }
                if *kind == "blob" {
                    got.insert(oid.to_string(), rest[..size].to_vec());
                }
                rest = &rest[size + 1..];
            }
            _ => return Err(bad("头一行格式不对")),
        }
    }
    if !rest.is_empty() {
        return Err(bad("多出了内容"));
    }
    Ok(got)
}

/// `parent → commit` 改过的路径里落在 `within` 的那些。进程内读不了时交回 `git diff-tree`。
pub fn touched_paths(
    repo: &str,
    parent: &str,
    commit: &str,
    within: &BTreeSet<String>,
) -> Result<BTreeSet<String>> {
    let all: Vec<String> = git_read::or_cli(
        "列 commit 改过的路径",
        || {
            Ok(git_read::tree_changes(repo, parent, commit)?
                .into_iter()
                .map(|c| c.path)
                .collect())
        },
        || {
            Ok(run_git(
                repo,
                &[
                    "diff-tree",
                    "-r",
                    "-z",
                    "--no-renames",
                    "--name-only",
                    parent,
                    commit,
                ],
            )?
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect())
        },
    )?;
    Ok(all.into_iter().filter(|p| within.contains(p)).collect())
}

/// [`supersede_safe`] 的一个文件：`svn` 是新基线的 blob，`base` / `mine` 是提交前后的 blob。
///
/// 只走 git 命令：与 [`remerge`] 读到的是同一份内容。libgit2 在 SHA-256 仓库、有 replace ref 时读不了
/// 或读到的不一样（第二轮独立 review 第 1 条）。先取大小：有一份超过 8 MB 时只读 SVN 那一份判二进制，
/// 提交前后的两份不读（第 2 条）。
///
/// 大小与内容先查 `blobs`（预读），没有的照旧起进程读。
fn supersede_ok(
    repo: &str,
    svn: &str,
    base: &str,
    mine: &str,
    blobs: &SupersedeBlobs,
) -> Result<bool> {
    let bad = || GitError::new("svn_follow_disk", "git cat-file --batch-check 的输出读不懂");
    let sizes = match [svn, base, mine].map(|o| blobs.sizes.get(o).copied()) {
        [Some(a), Some(b), Some(c)] => vec![a, b, c],
        _ => run_git_stdin(
            repo,
            &["cat-file", "--batch-check=%(objectsize)"],
            format!("{svn}\n{base}\n{mine}\n").as_bytes(),
        )?
        .lines()
        .map(|l| l.trim().parse::<u64>().map_err(|_| bad()))
        .collect::<Result<Vec<u64>>>()?,
    };
    if sizes.len() != 3 {
        return Err(bad());
    }
    let read = |oid: &str| -> Result<Cow<[u8]>> {
        match blobs.contents.get(oid) {
            Some(b) => Ok(Cow::Borrowed(b.as_slice())),
            None => run_git_bytes(repo, &["cat-file", "blob", oid]).map(Cow::Owned),
        }
    };
    if sizes.iter().any(|n| *n > MAX_BYTES) {
        // TortoiseSVN 提交的那一版是二进制（贴图、模型），就是整个提交的；是文本就不核对、不换
        return Ok(is_binary(&read(svn)?));
    }
    let three = [read(svn)?, read(base)?, read(mine)?];
    if three.iter().any(|b| wide_bom(b)) {
        return Ok(false);
    }
    if three.iter().any(|b| is_binary(b)) {
        return Ok(true);
    }
    let [svn_bytes, ..] = three;
    Ok(match remerge(repo, svn, base, mine)? {
        Remerged::Clean(merged) => merged.as_slice() == &*svn_bytes,
        Remerged::Conflict(t) => t.outside_matches(&svn_bytes) == Some(true),
    })
}

/// 两端判定（`svn_follow_two_end`）读的三方合并：以 `base` 为合并基础合 `ours` 与 `theirs`，干净时给
/// 结果，冲突时 `None`。与 [`supersede_safe`] 用同一个 [`remerge`]，两边对「干净」的理解不会分叉。
pub fn merge_clean(repo: &str, ours: &str, base: &str, theirs: &str) -> Result<Option<Vec<u8>>> {
    Ok(match remerge(repo, ours, base, theirs)? {
        Remerged::Clean(b) => Some(b),
        Remerged::Conflict(_) => None,
    })
}

/// 两端判定一个文件最多读进内存的字节数（各版本去重后加起来）。版本数随分支长度增长，长分支上反复改
/// 一个几 MB 的文件时不设上限会按「提交数 × 文件大小」涨（第二轮 review 第 2 条）。超过就不判，照旧冲突。
pub const TWO_END_MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

/// 两端判定能逐行看的 blob：每个不超过 [`MAX_BYTES`]、去重后合计不超过 [`TWO_END_MAX_TOTAL_BYTES`]、
/// 不是二进制、不带 UTF-16 / UTF-32 BOM（与 [`supersede_ok`] 的门槛相同）。读不出来报错，调用方按「不能
/// 判定」处理。返回 OID → 内容，同一个 OID 只读一次。
pub fn line_checkable_blobs(
    repo: &str,
    oids: &[&str],
) -> Result<Option<BTreeMap<String, Vec<u8>>>> {
    let unique: Vec<&str> = oids
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let sizes = batch_sizes(repo, &unique)?;
    if !within_two_end_budget(&unique, &sizes) {
        return Ok(None);
    }
    let mut out = BTreeMap::new();
    for o in unique {
        let b = run_git_bytes(repo, &["cat-file", "blob", o])?;
        if wide_bom(&b) || is_binary(&b) {
            return Ok(None);
        }
        out.insert(o.to_string(), b);
    }
    Ok(Some(out))
}

/// [`line_checkable_blobs`] 的大小门槛：每个都量得到、不超过 [`MAX_BYTES`]，合计不超过
/// [`TWO_END_MAX_TOTAL_BYTES`]。`oids` 已去重。
fn within_two_end_budget(oids: &[&str], sizes: &BTreeMap<String, u64>) -> bool {
    let mut total: u64 = 0;
    for o in oids {
        match sizes.get(*o) {
            Some(n) if *n <= MAX_BYTES => total = total.saturating_add(*n),
            _ => return false,
        }
    }
    total <= TWO_END_MAX_TOTAL_BYTES
}

/// 与 git 的 `buffer_is_binary` 相同：前 8000 字节里有 NUL。带 UTF-16 / UTF-32 BOM 的不算（那是文本）。
fn is_binary(b: &[u8]) -> bool {
    !wide_bom(b) && b[..b.len().min(BINARY_PROBE)].contains(&0)
}

/// UTF-16 / UTF-32 的 BOM（`FF FE` 同时盖住 UTF-32 LE）。这类文本按字节有 NUL，git 当成二进制。
fn wide_bom(head: &[u8]) -> bool {
    head.starts_with(&[0xFF, 0xFE])
        || head.starts_with(&[0xFE, 0xFF])
        || head.starts_with(&[0x00, 0x00, 0xFE, 0xFF])
}

/// 一行（不含行尾）是不是 `open` / `close` 标记行。
fn is_line(line: &[u8], marker: &[u8]) -> bool {
    let l = line.strip_suffix(b"\n").unwrap_or(line);
    let l = l.strip_suffix(b"\r").unwrap_or(l);
    l == marker
}

/// `template` 去掉冲突块（`open` 行到 `close` 行，含两行）之后剩下的各段，`disk` 是否等于
/// `s0 X1 s1 … Xn sn`（每个 `Xi` 可以是任意行，包括空）。按行比，行尾一起比。
///
/// 贪心最左匹配：开头段与结尾段钉死在两头，中间各段依次找最左的出现。对这种只有通配的模式，
/// 存在任何一种切法时贪心也一定找得到。
///
/// 模板里没有冲突块、或者标记不成对时为 `None`。
pub fn outside_hunks_match(
    template: &[u8],
    disk: &[u8],
    open: &[u8],
    close: &[u8],
) -> Option<bool> {
    let mut segs: Vec<Vec<&[u8]>> = vec![Vec::new()];
    let mut inside = false;
    for line in template.split_inclusive(|b| *b == b'\n') {
        if is_line(line, open) {
            if inside {
                return None;
            }
            inside = true;
        } else if is_line(line, close) {
            if !inside {
                return None;
            }
            inside = false;
            segs.push(Vec::new());
        } else if !inside {
            segs.last_mut()?.push(line);
        }
    }
    if inside || segs.len() < 2 {
        return None;
    }
    let d: Vec<&[u8]> = disk.split_inclusive(|b| *b == b'\n').collect();
    let first = &segs[0];
    let last = &segs[segs.len() - 1];
    if first.len() + last.len() > d.len() {
        return Some(false);
    }
    if d[..first.len()] != first[..] || d[d.len() - last.len()..] != last[..] {
        return Some(false);
    }
    let end = d.len() - last.len();
    let mut pos = first.len();
    for s in &segs[1..segs.len() - 1] {
        match find(&d[pos..end], s) {
            Some(i) => pos += i + s.len(),
            None => return Some(false),
        }
    }
    Some(true)
}

/// `hay` 里 `needle` 最左一次连续出现的位置。空的 `needle` 在 0。
fn find(hay: &[&[u8]], needle: &[&[u8]]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == needle[..])
}

/// 行首正好 7 个 `<` 或 `>`，后面是空格或行尾。单独的 `=======` 不算：注释里很常见，而且
/// TortoiseSVN 留下的冲突一定带着开头与结尾两行。
pub fn has_conflict_markers(bytes: &[u8]) -> bool {
    bytes.split(|b| *b == b'\n').any(|line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        b"<>".iter().any(|ch| {
            line.len() >= 7
                && line[..7].iter().all(|b| b == ch)
                && (line.len() == 7 || line[7] == b' ')
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(v: &[(&str, u64)]) -> BTreeMap<String, u64> {
        v.iter().map(|(o, n)| (o.to_string(), *n)).collect()
    }

    #[test]
    fn the_two_end_budget_counts_each_version_once_and_caps_the_total() {
        let mb = 1024 * 1024;
        // 9 个 7 MB 的不同版本：每个都在单文件上限内，合计 63 MB，不超
        let ids: Vec<String> = (0..9).map(|i| format!("o{i}")).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let s: BTreeMap<String, u64> = ids.iter().map(|o| (o.clone(), 7 * mb)).collect();
        assert!(within_two_end_budget(&refs, &s));
        // 再多一个就超过 64 MB
        let mut more = s.clone();
        more.insert("o9".into(), 7 * mb);
        let mut refs_more = refs.clone();
        refs_more.push("o9");
        assert!(!within_two_end_budget(&refs_more, &more));
        // 单个超过 MAX_BYTES、量不到大小，都不判
        assert!(!within_two_end_budget(
            &["a"],
            &sizes(&[("a", MAX_BYTES + 1)])
        ));
        assert!(!within_two_end_budget(&["a"], &sizes(&[])));
    }
}
