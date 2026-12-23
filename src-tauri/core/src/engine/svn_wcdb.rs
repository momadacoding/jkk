//! 只读查询 svn 工作副本的 `wc.db`。
//!
//! # 为什么不用 svn 命令
//!
//! 跟进的体检要找出被 `--set-depth=exclude` 掉的节点，原来用 `svn info -R --xml`：它把白名单
//! 底下每个节点的信息都打一遍，2 万文件的 fixture 上要 0.75–1.9 s，而且与体检的 `svn diff`
//! 抢同一个 `wc.db` 的锁（svn 的只读命令在同一工作副本上基本串行，见
//! `docs/superpowers/plans/2026-11-14-follow-overlap-decisions.md`）。被排除的节点在 `wc.db`
//! 里就是 `NODES.presence = 'excluded'` 的那几行，查一次几十毫秒。
//!
//! # 依据
//!
//! Subversion 没有对外的表结构文档。这里用到的表、列与取值只来自它源码里的
//! `subversion/libsvn_wc/wc-metadata.sql`（格式 31 的建表语句与列注释）与 `wc.h`（格式号
//! 对照：1.8.x–1.14.x 是 31；1.15.x 引入 32，默认仍是 31）。结果是否与 svn 相同由
//! `tests/svn_wcdb.rs` 逐个场景与 `svn info -R --xml` 比对。
//!
//! # 认不出来就不读
//!
//! 下面任何一条不满足都返回 `Err`（说明原因），调用方照旧跑 svn：
//!
//! - 格式号（`PRAGMA user_version`）不是 31；
//! - `WORK_QUEUE` 里有没做完的活（操作被打断，此刻 `wc.db` 与磁盘可能不一致）。只读的
//!   `svn info` 并不因此拒绝，这一条是我们自己保守：那时交给 svn，由它照原来的方式给结果；
//! - 单元没有 `wcroot-abspath`、不在它的工作副本根底下、或它的根在 `NODES` 里查不到；
//! - 出现了 `file` / `dir` 以外的 kind；
//! - 打不开、被锁住超时、或任何一条查询失败。
//!
//! 打开方式是只读（`SQLITE_OPEN_READ_ONLY`），不建 journal，不改 `wc.db` 的任何字节。

use crate::engine::perf;
use crate::engine::svn_tombstone::fault::{self, Point};
use crate::engine::svn_wc::WcIdentity;
use crate::engine::svn_xml::NodeStatus;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

/// 认得的唯一格式号（`wc.h`：1.8.x 到 1.14.x，以及 1.15.x 的默认格式）。
const FORMAT: i64 = 31;

/// 与 svn 自己的 busy timeout 相同（libsvn_subr/sqlite.c 的 `BUSY_TIMEOUT`，10 秒）：svn 正在
/// 写的时候，`svn info -R` 也是等这么久。
const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

/// 每个单元底下被排除的节点：仓库相对路径（正斜杠）→ kind（`file` / `dir`）。
///
/// 与 `svn info -R --xml -- <各单元>@` 再挑 `<depth>exclude</depth>` 的结果相同
/// （`svn_xml::parse_excluded_nodes`）。`repo_root` 是单元路径的基准（svn 命令的 cwd）。
pub fn excluded_nodes(
    repo_root: &str,
    units: &[WcIdentity],
) -> std::result::Result<BTreeMap<String, String>, String> {
    if fault::hit(Point::WcdbRefused).is_err() {
        return Err("测试注入：认不出这个工作副本".to_string());
    }
    if let Some(earlier) = take_adopted(repo_root, units) {
        return earlier;
    }
    query_all(repo_root, units)
}

/// 提前查好的一份（[`probe`]），由 [`Probe::adopt`] 交给同一线程上随后的 [`excluded_nodes`]。
pub struct Probe {
    repo_root: String,
    units: Vec<WcIdentity>,
    result: std::result::Result<BTreeMap<String, String>, String>,
}

/// [`Probe::adopt`] 的守卫：drop 时没被取走的那份作废。
#[must_use = "守卫一 drop，提前查好的结果就作废"]
pub struct Adopted(());

thread_local! {
    static ADOPTED: std::cell::RefCell<Option<Probe>> = const { std::cell::RefCell::new(None) };
}

impl Probe {
    /// 结果能不能用（`Ok`）。
    pub fn is_ok(&self) -> bool {
        self.result.is_ok()
    }

    /// 交给当前线程上随后的 [`excluded_nodes`]：同一个 `repo_root` 与单元列表时直接拿这份
    /// （成功的结果，或「认不出来」的结论），只拿一次。
    pub fn adopt(self) -> Adopted {
        ADOPTED.with(|a| *a.borrow_mut() = Some(self));
        Adopted(())
    }
}

impl Drop for Adopted {
    fn drop(&mut self) {
        ADOPTED.with(|a| a.borrow_mut().take());
    }
}

fn take_adopted(
    repo_root: &str,
    units: &[WcIdentity],
) -> Option<std::result::Result<BTreeMap<String, String>, String>> {
    ADOPTED.with(|a| {
        let mut slot = a.borrow_mut();
        let fits = slot
            .as_ref()
            .is_some_and(|p| p.repo_root == repo_root && p.units == units);
        fits.then(|| slot.take().map(|p| p.result)).flatten()
    })
}

/// 现在就查一次，结果留着交给随后的体检（[`Probe::adopt`]）。
///
/// 跟进在磁盘录完（`git add -A`）之后调用它，与原来预跑 `svn info -R` 是同一个时刻：两者
/// 之间发生的排除，体检原来也看不到，由纳入集合核对与下一次检测兜住。查一次就够，不让
/// 体检再查（再查一次也可能撞上同一把锁、再等一轮 busy timeout）。
pub fn probe(repo_root: &str, units: &[WcIdentity]) -> Probe {
    let result = if fault::hit(Point::WcdbRefused).is_err() {
        Err("测试注入：认不出这个工作副本".to_string())
    } else {
        query_all(repo_root, units)
    };
    Probe {
        repo_root: repo_root.to_string(),
        units: units.to_vec(),
        result,
    }
}

fn query_all(
    repo_root: &str,
    units: &[WcIdentity],
) -> std::result::Result<BTreeMap<String, String>, String> {
    let started = perf::enabled().then(perf::now_ms);
    let mut out = BTreeMap::new();
    for u in units {
        for (p, kind) in excluded_in_unit(repo_root, u)? {
            out.insert(p, kind);
        }
    }
    if let Some(ts) = started {
        let mut rec = perf::Record::rust("query", "wc.db excluded nodes");
        rec.ts = ts;
        rec.dur = perf::now_ms() - ts;
        perf::record(&rec);
    }
    Ok(out)
}

fn excluded_in_unit(
    repo_root: &str,
    u: &WcIdentity,
) -> std::result::Result<Vec<(String, String)>, String> {
    let wc_root = u
        .wc_root_abspath
        .as_deref()
        .ok_or_else(|| format!("`{}` 没有工作副本根", u.wc_root))?;
    let unit_abs = format!("{}/{}", norm(repo_root), norm(&u.wc_root));
    let sub = within(&unit_abs, &norm(wc_root))
        .ok_or_else(|| format!("`{}` 不在工作副本根 `{wc_root}` 底下", u.wc_root))?;

    let db = open(&Path::new(wc_root).join(".svn").join("wc.db"))?;
    let rows = query(&db, &sub).map_err(|e| format!("查询 wc.db 失败：{e}"))?;
    let rows = rows?;
    Ok(rows
        .into_iter()
        .map(|(relpath, kind)| (repo_relative(&u.wc_root, &sub, &relpath), kind))
        .collect())
}

fn open(path: &Path) -> std::result::Result<Connection, String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(path, flags)
        .map_err(|e| format!("打不开 `{}`：{e}", path.display()))?;
    db.busy_timeout(BUSY_TIMEOUT)
        .map_err(|e| format!("设不了 busy timeout：{e}"))?;
    Ok(db)
}

/// 外层 `Err` 是 SQLite 报的错，内层 `Err` 是「认不出来」。
type Rows = std::result::Result<Vec<(String, String)>, String>;

fn query(db: &Connection, sub: &str) -> rusqlite::Result<Rows> {
    // 几条查询在同一个读事务里，看到的是同一时刻的 wc.db
    let tx = db.unchecked_transaction()?;

    let format: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if format != FORMAT {
        return Ok(Err(format!("工作副本格式是 {format}，只认 {FORMAT}")));
    }
    let pending: Option<i64> = tx
        .query_row("SELECT 1 FROM work_queue LIMIT 1", [], |r| r.get(0))
        .optional()?;
    if pending.is_some() {
        return Ok(Err("有没做完的操作（WORK_QUEUE 非空）".to_string()));
    }
    // 工作副本根那一行的 local_abspath 是 NULL（wc-metadata.sql 的 WCROOT 注释）
    let ids: Vec<i64> = tx
        .prepare("SELECT id FROM wcroot WHERE local_abspath IS NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let [wc_id] = ids[..] else {
        return Ok(Err(format!("WCROOT 里有 {} 个根", ids.len())));
    };

    let root: Option<String> = tx
        .query_row(
            &format!(
                "SELECT presence FROM nodes n WHERE wc_id = ?1 AND local_relpath = ?2 AND {TOP}"
            ),
            rusqlite::params![wc_id, sub],
            |r| r.get(0),
        )
        .optional()?;
    if root.as_deref() != Some("normal") {
        return Ok(Err(format!(
            "单元的根 `{sub}` 在 wc.db 里是 {}",
            root.as_deref().unwrap_or("（查不到）")
        )));
    }

    let found: Vec<(String, String)> = tx
        .prepare(&excluded_sql(sub))?
        .query_map(rusqlite::params![wc_id, sub], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if let Some((p, k)) = found.iter().find(|(_, k)| k != "file" && k != "dir") {
        return Ok(Err(format!("`{p}` 的 kind 是 {k}")));
    }
    Ok(Ok(found))
}

/// 一个单元在 wc.db 里的形状，决定体检的 floor 比对能不能由工作副本自己回答
/// （`svn_health` 的本地 floor，日志 `2026-11-17-floor-check-by-status-decisions.md`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FloorShape {
    /// 每个节点都满足 `changed_revision ≤ F ≤ revision`（`stale` 里的文件除外），没有 switch、
    /// 稀疏检出、not-present、本地 add/delete/copy/move、冲突、file external、未完成的操作。
    /// 这时 `svn diff --old=<url>@F --new=<单元>` 的结论只取决于本地修改。
    Regular {
        /// 单元底下的目录（仓库相对）。status 不给 kind，体检要剔掉目录条目时用。
        dirs: BTreeSet<String>,
        /// 不满足 `c ≤ F ≤ n` 的**文件**（仓库相对）。F 上的内容可能与 pristine 不同，diff 会
        /// 向服务器要它们。调用方确认它们都另有归属（映射单列，或不是 W-file）才能用本地结论。
        stale: Vec<String>,
        /// 单元根的 `changed_revision`。`c ≤ F ≤ n` 只沿**节点的历史**成立，不沿路径：单元的上级目录
        /// 在 F 之后被复制或替换过时，F 上这个 URL 挂的是另一条历史（或者根本还没有）。调用方要向
        /// 服务器确认 `<url>@F` 的最后修改正是它（独立 review 第 1 条）。
        root_changed: u64,
    },
    /// 必须问服务器。字符串说明为什么（写进日志与性能打点）。
    Irregular(String),
}

/// (仓库根, 单元 `wc_root`, floor) → 形状。
type FloorShapeKey = (String, String, u64);

thread_local! {
    /// [`floor_shapes`] 在一次扫描快照里读过的结果，带着快照的代次；代次变了就整份作废。
    static FLOOR_SHAPES: std::cell::RefCell<Option<(u64, BTreeMap<FloorShapeKey, FloorShape>)>> =
        const { std::cell::RefCell::new(None) };
}

/// 每个单元的 [`FloorShape`]，键是 `WcIdentity::wc_root`。某个单元读不了或认不出（格式、未完成的
/// 操作、根查不到……，同 [`excluded_nodes`]）时，那个单元是 `Irregular`，不连累别的单元。外层 `Err`
/// 只有测试注入。
pub fn floor_shapes(
    repo_root: &str,
    units: &[WcIdentity],
    floor: u64,
) -> std::result::Result<BTreeMap<String, FloorShape>, String> {
    if fault::hit(Point::FloorShapeRefused).is_err() {
        return Err("测试注入：不用本地 floor".to_string());
    }
    // 同一次扫描快照里（`svn_cli::scan_scope_generation`）同一个单元、同一个 floor 只读一次：体检的预跑
    // 与体检本身各问一次，部分跟进的第二遍再问两次，之间工作副本没被 SVN 改过（计划 2026-11-22 T3；
    // 2026-11-21 使用报告 §2.7，现场每次 1.5 s）。范围内的 `svn status` 本来就是同一份快照
    let generation = crate::engine::svn_cli::scan_scope_generation();
    let key = |u: &WcIdentity| (repo_root.to_string(), u.wc_root.clone(), floor);
    if let Some(g) = generation {
        let hit = FLOOR_SHAPES.with(|c| match &*c.borrow() {
            Some((cg, m)) if *cg == g => units
                .iter()
                .map(|u| m.get(&key(u)).map(|s| (u.wc_root.clone(), s.clone())))
                .collect::<Option<BTreeMap<_, _>>>(),
            _ => None,
        });
        if let Some(out) = hit {
            return Ok(out);
        }
    }
    let started = perf::enabled().then(perf::now_ms);
    let mut out = BTreeMap::new();
    for u in units {
        let shape = shape_of_unit(repo_root, u, floor)
            .unwrap_or_else(|why| FloorShape::Irregular(format!("wc.db 认不出：{why}")));
        out.insert(u.wc_root.clone(), shape);
    }
    if let Some(g) = generation {
        FLOOR_SHAPES.with(|c| {
            let mut c = c.borrow_mut();
            if c.as_ref().is_none_or(|(cg, _)| *cg != g) {
                *c = Some((g, BTreeMap::new()));
            }
            if let Some((_, m)) = c.as_mut() {
                for u in units {
                    if let Some(s) = out.get(&u.wc_root) {
                        m.insert(key(u), s.clone());
                    }
                }
            }
        });
    }
    if let Some(ts) = started {
        let mut rec = perf::Record::rust("query", "wc.db floor shape");
        rec.ts = ts;
        rec.dur = perf::now_ms() - ts;
        perf::record(&rec);
    }
    Ok(out)
}

fn shape_of_unit(
    repo_root: &str,
    u: &WcIdentity,
    floor: u64,
) -> std::result::Result<FloorShape, String> {
    let wc_root = u
        .wc_root_abspath
        .as_deref()
        .ok_or_else(|| format!("`{}` 没有工作副本根", u.wc_root))?;
    let unit_abs = format!("{}/{}", norm(repo_root), norm(&u.wc_root));
    let sub = within(&unit_abs, &norm(wc_root))
        .ok_or_else(|| format!("`{}` 不在工作副本根 `{wc_root}` 底下", u.wc_root))?;
    let db = open(&Path::new(wc_root).join(".svn").join("wc.db"))?;
    let shape = query_shape(&db, &sub, floor).map_err(|e| format!("查询 wc.db 失败：{e}"))??;
    Ok(match shape {
        FloorShape::Regular {
            dirs,
            stale,
            root_changed,
        } => FloorShape::Regular {
            dirs: dirs
                .iter()
                .map(|p| repo_relative(&u.wc_root, &sub, p))
                .collect(),
            stale: stale
                .iter()
                .map(|p| repo_relative(&u.wc_root, &sub, p))
                .collect(),
            root_changed,
        },
        irregular => irregular,
    })
}

/// 每个路径取 op_depth 最大的那一层：那是这个节点此刻的样子（BASE 是 0，WORKING 层更大，
/// wc-metadata.sql 的 NODES 注释）。svn info 报的也是这一层
const TOP: &str = "op_depth = (SELECT MAX(op_depth) FROM nodes m \
                   WHERE m.wc_id = n.wc_id AND m.local_relpath = n.local_relpath)";

/// 子树条件：`local_relpath` 是 `?2` 本身或在它底下（`?2` 为空串时是整个工作副本）。
///
/// 用区间而不是 LIKE：LIKE 不区分大小写，还要转义 `_` `%`。`/` 是 0x2F、`0` 是 0x30，
/// `sub/` 到 `sub0` 之间正好是 `sub/` 开头的全部路径（local_relpath 按字节比较）。
///
/// 写成「`sub` 到 `sub0` 的区间 + 残余条件」，空串单独一条。原来的 `?2 = '' OR local_relpath = ?2
/// OR (区间)` 结论相同，但 SQLite 规划时不知道 `?2` 的值，OR 里有一项与列无关，整个条件用不上主键，
/// 每个单元都扫一遍整个工作副本（2026-11-24 分析方案 2；`EXPLAIN QUERY PLAN` 见本文件的测试）。
/// 区间 `[sub, sub0)` 里除了 `sub` 本身和 `sub/…`，还有 `sub-x`、`sub.x` 这类兄弟（`-` `.` 都小于
/// `/`），残余条件把它们剔掉。
fn in_subtree(sub: &str) -> &'static str {
    if sub.is_empty() {
        // 仍然引用 `?2`：调用方总是绑两个参数
        "(?2 = '')"
    } else {
        "(local_relpath >= ?2 AND local_relpath < ?2 || '0' \
         AND (local_relpath = ?2 OR local_relpath >= ?2 || '/'))"
    }
}

/// [`query`] 的被排除节点。
fn excluded_sql(sub: &str) -> String {
    format!(
        "SELECT local_relpath, kind FROM nodes n \
         WHERE wc_id = ?1 AND presence = 'excluded' AND {TOP} AND {} \
         ORDER BY local_relpath",
        in_subtree(sub)
    )
}

/// [`query_shape`] 的 WORKING 层（本地增删、复制）。
fn working_sql(sub: &str) -> String {
    format!(
        "SELECT local_relpath FROM nodes WHERE wc_id = ?1 AND op_depth > 0 \
         AND {} LIMIT 1",
        in_subtree(sub)
    )
}

/// [`query_shape`] 的冲突。
fn conflict_sql(sub: &str) -> String {
    format!(
        "SELECT local_relpath FROM actual_node WHERE wc_id = ?1 \
         AND conflict_data IS NOT NULL AND {} LIMIT 1",
        in_subtree(sub)
    )
}

/// [`query_changelists`] 的 changelist。
fn changelist_sql(sub: &str) -> String {
    format!(
        "SELECT local_relpath, changelist FROM actual_node \
         WHERE wc_id = ?1 AND changelist IS NOT NULL AND {} ORDER BY local_relpath",
        in_subtree(sub)
    )
}

/// [`query_changelists`] 的 external。
fn externals_sql(sub: &str) -> String {
    format!(
        "SELECT local_relpath FROM externals WHERE wc_id = ?1 AND {} \
         ORDER BY local_relpath",
        in_subtree(sub)
    )
}

/// [`query_shape`] 的 BASE 层全部节点。
fn base_rows_sql(sub: &str) -> String {
    format!(
        "SELECT local_relpath, kind, presence, depth, revision, changed_revision, \
         repos_id, repos_path, file_external FROM nodes \
         WHERE wc_id = ?1 AND op_depth = 0 AND {} ORDER BY local_relpath",
        in_subtree(sub)
    )
}

/// [`FloorShape`] 的查询本体。路径是 wc.db 的 relpath，调用方换算。外层 `Err` 是 SQLite 报的错，
/// 中层 `Err` 是认不出来（照旧跑 diff）。
fn query_shape(
    db: &Connection,
    sub: &str,
    floor: u64,
) -> rusqlite::Result<std::result::Result<FloorShape, String>> {
    let tx = db.unchecked_transaction()?;
    let format: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if format != FORMAT {
        return Ok(Err(format!("工作副本格式是 {format}，只认 {FORMAT}")));
    }
    let pending: Option<i64> = tx
        .query_row("SELECT 1 FROM work_queue LIMIT 1", [], |r| r.get(0))
        .optional()?;
    if pending.is_some() {
        return Ok(Err("有没做完的操作（WORK_QUEUE 非空）".to_string()));
    }
    let ids: Vec<i64> = tx
        .prepare("SELECT id FROM wcroot WHERE local_abspath IS NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let [wc_id] = ids[..] else {
        return Ok(Err(format!("WCROOT 里有 {} 个根", ids.len())));
    };
    let irregular = |why: String| Ok(Ok(FloorShape::Irregular(why)));

    // 有人拿着工作副本锁：svn 操作正在进行或中途被杀（status 的 wc-locked）。不分子树：锁记在
    // 目录上、可以向下覆盖整棵树，判断它管不管到这个单元不值得
    let locked: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM wc_lock WHERE wc_id = ?1 LIMIT 1",
            [wc_id],
            |r| r.get(0),
        )
        .optional()?;
    if locked.is_some() {
        return irregular("工作副本被锁着（有 svn 操作正在进行或中途被杀）".to_string());
    }

    // WORKING 层（op_depth > 0）= 本地 add / delete / copy / move。diff 对它们的报法（added、
    // deleted、带历史的复制）status 给不全，交给 diff
    let working: Option<String> = tx
        .query_row(&working_sql(sub), rusqlite::params![wc_id, sub], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(p) = working {
        return irregular(format!(
            "`{p}` 有本地的增删或复制（svn add / delete / copy）"
        ));
    }

    // 冲突（文本、属性、树）。格式 31 全部记在 conflict_data 里（wc-metadata.sql 的 ACTUAL_NODE
    // 注释：老的几列在升级到格式 30 时并进来了）
    let conflict: Option<String> = tx
        .query_row(&conflict_sql(sub), rusqlite::params![wc_id, sub], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(p) = conflict {
        return irregular(format!("`{p}` 有冲突"));
    }

    struct Row {
        relpath: String,
        kind: String,
        presence: String,
        depth: Option<String>,
        revision: Option<i64>,
        changed: Option<i64>,
        repos_id: Option<i64>,
        repos_path: Option<String>,
        file_external: Option<i64>,
    }
    let rows: Vec<Row> = tx
        .prepare(&base_rows_sql(sub))?
        .query_map(rusqlite::params![wc_id, sub], |r| {
            Ok(Row {
                relpath: r.get(0)?,
                kind: r.get(1)?,
                presence: r.get(2)?,
                depth: r.get(3)?,
                revision: r.get(4)?,
                changed: r.get(5)?,
                repos_id: r.get(6)?,
                repos_path: r.get(7)?,
                file_external: r.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;

    let Some(root) = rows.iter().find(|r| r.relpath == sub) else {
        return Ok(Err(format!("单元的根 `{sub}` 在 wc.db 的 BASE 里查不到")));
    };
    if root.presence != "normal" {
        return Ok(Err(format!(
            "单元的根 `{sub}` 在 wc.db 里是 {}",
            root.presence
        )));
    }
    let (Some(root_repos), Some(root_path)) = (root.repos_id, root.repos_path.clone()) else {
        return Ok(Err(format!("单元的根 `{sub}` 没有仓库位置")));
    };
    let Some(root_changed) = root.changed.and_then(|c| u64::try_from(c).ok()) else {
        return Ok(Err(format!("单元的根 `{sub}` 没有最后修改的 revision")));
    };

    let floor = i64::try_from(floor).unwrap_or(i64::MAX);
    let mut dirs = BTreeSet::new();
    let mut stale = Vec::new();
    for r in &rows {
        // 被排除的节点整单元 diff 本来就不报，体检另外点名比（`svn_health` 的 excluded）
        if r.presence == "excluded" {
            continue;
        }
        if r.presence != "normal" {
            // not-present（提交了删除、父目录还没更新）、server-excluded、incomplete：F 上可能
            // 有工作副本里没有的东西
            return irregular(format!("`{}` 在 wc.db 里是 {}", r.relpath, r.presence));
        }
        if r.file_external.is_some() {
            return irregular(format!("`{}` 是 file external", r.relpath));
        }
        if r.kind != "file" && r.kind != "dir" {
            return irregular(format!("`{}` 的 kind 是 {}", r.relpath, r.kind));
        }
        // switch 过的子树：diff 拿它自己的 URL 去比，F 上的内容另有来处
        let rel = if sub.is_empty() {
            r.relpath.as_str()
        } else {
            r.relpath[sub.len()..].trim_start_matches('/')
        };
        let expect = match (root_path.is_empty(), rel.is_empty()) {
            (_, true) => root_path.clone(),
            (true, false) => rel.to_string(),
            (false, false) => format!("{root_path}/{rel}"),
        };
        if r.repos_id != Some(root_repos) || r.repos_path.as_deref() != Some(expect.as_str()) {
            return irregular(format!("`{}` 被 switch 到了别处", r.relpath));
        }
        if r.kind == "dir" {
            if r.depth.as_deref() != Some("infinity") {
                return irregular(format!(
                    "`{}` 是稀疏检出（depth={}）",
                    r.relpath,
                    r.depth.as_deref().unwrap_or("?")
                ));
            }
            dirs.insert(r.relpath.clone());
        }
        let (Some(n), Some(c)) = (r.revision, r.changed) else {
            return irregular(format!("`{}` 没有 revision", r.relpath));
        };
        if c <= floor && floor <= n {
            continue;
        }
        if r.kind == "dir" {
            // 目录的子项清单在 F 上可能不同：子项增删会让目录的 committed-rev 前进
            return irregular(format!(
                "目录 `{}` 在 r{n}（最后修改 r{c}），F 上的子项可能不同",
                r.relpath
            ));
        }
        stale.push(r.relpath.clone());
    }
    Ok(Ok(FloorShape::Regular {
        dirs,
        stale,
        root_changed,
    }))
}

/// external 最多跟几层。真实工程一两层；有环的定义（external 指回祖先）在磁盘上也展不开，这里只是
/// 不让一份坏掉的 wc.db 把递归带进死循环。
const MAX_EXTERNAL_DEPTH: usize = 16;

/// 白名单（含其中的目录 external）底下挂了 changelist 的文件：仓库相对路径（正斜杠）→ 列表名。
///
/// 与 `svn status --xml -- <白名单>` 里 `<changelist>` 块的 entry 相同（`tests/svn_wcdb.rs` 的
/// `changelists_*` 逐场景比对）。用途见 `svn_changelist`：更新、手动跟进、交付动磁盘之前记一份。
///
/// # 为什么不用 `svn_wc::enumerate_wcs` 找单元
///
/// 那要起 `svn info`，还要遍历一遍白名单找 external，而这次记录落在每次更新 / 交付的路上。这里从
/// 白名单条目往上找 `.svn/wc.db` 定位工作副本根，external 从 wc.db 的 `EXTERNALS` 表里读，全程
/// 不起进程。文件 external 的 changelist 记在所在工作副本的 `ACTUAL_NODE` 里，不用单独跟。
///
/// 认不出来时（模块头那几条，外加某条白名单不在任何工作副本里）返回 `Err`，调用方改用 svn。
pub fn changelists(
    repo_root: &str,
    whitelist: &[String],
) -> std::result::Result<BTreeMap<String, String>, String> {
    if fault::hit(Point::WcdbRefused).is_err() {
        return Err("测试注入：认不出这个工作副本".to_string());
    }
    let mut out = BTreeMap::new();
    for w in whitelist {
        let unit = norm(w);
        if unit.is_empty() {
            continue;
        }
        let unit_abs = format!("{}/{unit}", norm(repo_root));
        let wc_root =
            find_wc_root(&unit_abs).ok_or_else(|| format!("`{unit}` 不在任何 svn 工作副本里"))?;
        let sub = within(&unit_abs, &wc_root).unwrap_or_default();
        changelists_in(&wc_root, &unit, &sub, 0, &mut out)?;
    }
    Ok(out)
}

/// 文件 `path`（仓库相对）在工作副本 BASE 里的内容（pristine 原样，没展开关键字、没转换行尾）；
/// BASE 里没有它时内层是 `None`。外层 `None`：它不在任何 svn 工作副本里。
///
/// 只看 `op_depth = 0`（服务器那一侧），本地的增删不算。只读 `wc.db` 和 `.svn/pristine`。
pub fn base_content(
    repo_root: &str,
    path: &str,
) -> std::result::Result<Option<Option<Vec<u8>>>, String> {
    let abs = format!("{}/{}", norm(repo_root), norm(path));
    let Some(wc_root) = find_wc_root(&abs) else {
        return Ok(None);
    };
    let rel = within(&abs, &wc_root).unwrap_or_default();
    let svn = Path::new(&wc_root).join(".svn");
    let db = open(&svn.join("wc.db"))?;
    let failed = |e: rusqlite::Error| format!("查询 wc.db 失败：{e}");
    let format: i64 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(failed)?;
    if format != FORMAT {
        return Err(format!("wc.db 的格式号是 {format}，只认得 {FORMAT}"));
    }
    let row: Option<Option<String>> = db
        .query_row(
            "SELECT checksum FROM NODES WHERE local_relpath = ?1 AND op_depth = 0 AND presence = 'normal'",
            [&rel],
            |r| r.get(0),
        )
        .optional()
        .map_err(failed)?;
    let Some(checksum) = row else {
        return Ok(Some(None));
    };
    // `$sha1$<40 位十六进制>`，对应 `.svn/pristine/<前两位>/<全部>.svn-base`
    let sha1 = checksum
        .as_deref()
        .and_then(|c| c.strip_prefix("$sha1$"))
        .filter(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| format!("`{path}` 的 checksum 认不出来：{checksum:?}"))?;
    let file = svn
        .join("pristine")
        .join(&sha1[..2])
        .join(format!("{sha1}.svn-base"));
    std::fs::read(&file)
        .map(|b| Some(Some(b)))
        .map_err(|e| format!("读不了 `{}`：{e}", file.display()))
}

/// 从 `abs` 往上第一个有 `.svn/wc.db` 的目录（svn 1.7 起只有工作副本根有 `.svn`；目录 external
/// 是独立的工作副本，有它自己的）。`abs` 是文件或不存在时也照样往上找。
///
/// 工作副本根可以在仓库根之上（`.git` 放在工作副本的子目录里），所以不在仓库根处停。
fn find_wc_root(abs: &str) -> Option<String> {
    let mut p = abs;
    loop {
        if Path::new(&format!("{p}/.svn/wc.db")).is_file() {
            return Some(p.to_string());
        }
        p = parent_dir(p)?;
    }
}

/// 正斜杠路径的上一级；到盘符根（`C:`）或 UNC 共享根（`//server/share`）为止，再往上是 `None`。
///
/// 不能一路截到空串：那会去查 `/.svn/wc.db`，也就是**当前盘**的根，与这个仓库毫无关系（独立
/// review 第 5 条）。
fn parent_dir(p: &str) -> Option<&str> {
    let parent = &p[..p.rfind('/')?];
    let unc_host = parent
        .strip_prefix("//")
        .is_some_and(|rest| !rest.contains('/'));
    if parent.is_empty() || unc_host {
        return None;
    }
    Some(parent)
}

fn changelists_in(
    wc_root: &str,
    unit: &str,
    sub: &str,
    depth: usize,
    out: &mut BTreeMap<String, String>,
) -> std::result::Result<(), String> {
    if depth > MAX_EXTERNAL_DEPTH {
        return Err(format!(
            "external 嵌套超过 {MAX_EXTERNAL_DEPTH} 层：`{unit}`"
        ));
    }
    let db = open(&Path::new(wc_root).join(".svn").join("wc.db"))?;
    let (rows, externals) =
        query_changelists(&db, sub).map_err(|e| format!("查询 wc.db 失败：{e}"))??;
    for (relpath, name) in rows {
        out.insert(repo_relative(unit, sub, &relpath), name);
    }
    for ext in externals {
        let ext_abs = format!("{wc_root}/{ext}");
        // 没检出的 external、文件 external 都没有自己的 wc.db：前者没有可丢的 changelist，后者的
        // changelist 已经在上面的 ACTUAL_NODE 里
        if !Path::new(&ext_abs).join(".svn").join("wc.db").is_file() {
            continue;
        }
        changelists_in(
            &ext_abs,
            &repo_relative(unit, sub, &ext),
            "",
            depth + 1,
            out,
        )?;
    }
    Ok(())
}

/// 挂了 changelist 的 `(relpath, 列表名)`，以及子树里 external 的 relpath。外层 `Err` 是 SQLite
/// 报的错，内层 `Err` 是「认不出来」。
type ChangelistRows = std::result::Result<(Vec<(String, String)>, Vec<String>), String>;

fn query_changelists(db: &Connection, sub: &str) -> rusqlite::Result<ChangelistRows> {
    let tx = db.unchecked_transaction()?;
    let format: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if format != FORMAT {
        return Ok(Err(format!("工作副本格式是 {format}，只认 {FORMAT}")));
    }
    let pending: Option<i64> = tx
        .query_row("SELECT 1 FROM work_queue LIMIT 1", [], |r| r.get(0))
        .optional()?;
    if pending.is_some() {
        return Ok(Err("有没做完的操作（WORK_QUEUE 非空）".to_string()));
    }
    let ids: Vec<i64> = tx
        .prepare("SELECT id FROM wcroot WHERE local_abspath IS NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let [wc_id] = ids[..] else {
        return Ok(Err(format!("WCROOT 里有 {} 个根", ids.len())));
    };
    let rows: Vec<(String, String)> = tx
        .prepare(&changelist_sql(sub))?
        .query_map(rusqlite::params![wc_id, sub], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let externals: Vec<String> = tx
        .prepare(&externals_sql(sub))?
        .query_map(rusqlite::params![wc_id, sub], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Ok((rows, externals)))
}

/// 跟进发布前锁内复核（`svn_follow::still_valid`）要的节点表，直接从 wc.db 推出，不起 `svn status`
/// （计划 2026-11-30-follow-record-speedup.md §4.3，实测见 `2026-11-30-follow-record-speedup-pr2-decisions.md`）。
///
/// # 为什么能不看磁盘
///
/// 这份节点表只给两处用：`svn_nodes::compute_map`（路径、`node_rev`、`commit_rev`，`dir_revs` 按「是别的
/// 节点的祖先」认目录）与 `svn_sync::judge_nodes`（另看 item 是不是 unversioned / ignored / external /
/// added / replaced，以及 `copied`、`author`、`wc_locked`）。两处都不区分 normal / modified / missing，
/// 所以这里一律记 normal，不判断「文件改没改」（2026-11-14 决策日志否决的正是那件事）。
///
/// # 与 `svn status` 的差别，以及为什么调用方看不出来
///
/// - 不列未版本控制、被忽略的条目。两个调用方本来就跳过它们，唯一的影响是 `dir_revs`：一个只剩
///   未版本控制文件的受控目录，在 svn 那条路上因为有子项而算目录。所以推出来的节点里没有子孙的受控
///   目录要读一次磁盘，除 `.svn` 外有任何条目就整次退回（[`node_statuses_confirming`] 先交给调用方
///   确认是不是只有被忽略的条目）。
/// - 结果与 [`crate::engine::svn_nodes::read_node_status`] 同样按路径升序、同样去重（external 根留带
///   revision 的那条）。
///
/// # 认不出就退回
///
/// 返回 `Err`（原因写进性能记录与日志）时调用方照旧跑 `svn status`。除了模块头那几条（格式、
/// WORK_QUEUE、WCROOT），以下也一律退回：写锁（`WC_LOCK` 非空，判定要准确的锁位置）；冲突；
/// move；替换或几层叠在一起的本地改动；file external；switch；稀疏目录；没检出的目录 external；
/// 任何认不出的 presence 或 kind；某条白名单不在任何工作副本里；一个带 revision 的节点都没有
/// （`parse_node_status` 在这种情况下报错，必须走 svn 才能得到同一个结局）。
pub fn node_statuses(
    repo_root: &str,
    whitelist: &[String],
) -> std::result::Result<Vec<NodeStatus>, String> {
    read_recorded(repo_root, whitelist, None)
}

/// 「只含 svn 不管的条目」的受控目录（仓库相对路径）→ 它们除自身外是不是只有被忽略的条目。
pub type OnlyIgnored<'a> = &'a dyn Fn(&[String]) -> std::result::Result<bool, String>;

/// 同 [`node_statuses`]，但「受控目录里只有 svn 不管的条目」先交给 `only_ignored` 确认：它说这些目录
/// 除自身外只有被忽略的条目，就不退回（计划 2026-12-02-follow-speedup-2.md §3.1）。
///
/// svn 那条路（[`crate::engine::svn_nodes::read_node_status`]）同样丢掉 `item="ignored"`，这种目录在两条
/// 路上都没有子项，结果相同。确认由调用方给：本模块不起 svn 进程。确认说「不是」或出错时照旧整次退回，
/// 类别不变。
pub fn node_statuses_confirming(
    repo_root: &str,
    whitelist: &[String],
    only_ignored: OnlyIgnored,
) -> std::result::Result<Vec<NodeStatus>, String> {
    read_recorded(repo_root, whitelist, Some(only_ignored))
}

fn read_recorded(
    repo_root: &str,
    whitelist: &[String],
    only_ignored: Option<OnlyIgnored>,
) -> std::result::Result<Vec<NodeStatus>, String> {
    let started = perf::enabled().then(perf::now_ms);
    let out = if fault::hit(Point::NodeStatusRefused).is_err() {
        Err(Refusal::new("测试注入", "认不出这个工作副本".to_string()))
    } else {
        collect_node_statuses(repo_root, whitelist, only_ignored)
    };
    if let Some(ts) = started {
        let mut rec = perf::Record::rust("query", "wc.db node status");
        rec.ts = ts;
        rec.dur = perf::now_ms() - ts;
        rec.ok = out.is_ok();
        match &out {
            Ok((nodes, confirmed)) => {
                rec.meta.insert("nodes".into(), nodes.len().into());
                rec.meta.insert("confirmedDirs".into(), (*confirmed).into());
            }
            // 只记类别，不带路径：性能记录要能按类计数
            Err(r) => {
                rec.meta.insert("fallback".into(), r.kind.into());
            }
        }
        perf::record(&rec);
    }
    out.map(|(nodes, _)| nodes)
        .map_err(|r| format!("{}：{}", r.kind, r.detail))
}

/// [`node_statuses`] 认不出的原因：`kind` 是固定的类别（进性能记录），`detail` 带路径（进日志）。
struct Refusal {
    kind: &'static str,
    detail: String,
}

impl Refusal {
    fn new(kind: &'static str, detail: String) -> Self {
        Self { kind, detail }
    }
}

/// 推出来的一个节点，外加它是不是目录（`svn status` 不给 kind，[`dirs_hiding_unversioned`] 要）。
struct Derived {
    node: NodeStatus,
    dir: bool,
}

/// 推出来的节点，外加交给确认、确认通过的目录个数（进性能记录）。
fn collect_node_statuses(
    repo_root: &str,
    whitelist: &[String],
    only_ignored: Option<OnlyIgnored>,
) -> std::result::Result<(Vec<NodeStatus>, usize), Refusal> {
    let mut merged: BTreeMap<String, Derived> = BTreeMap::new();
    for w in whitelist {
        let unit = norm(w);
        if unit.is_empty() {
            continue;
        }
        let unit_abs = format!("{}/{unit}", norm(repo_root));
        let wc_root = find_wc_root(&unit_abs).ok_or_else(|| {
            Refusal::new(
                "白名单不在工作副本里",
                format!("`{unit}` 不在任何 svn 工作副本里"),
            )
        })?;
        let sub = within(&unit_abs, &wc_root).unwrap_or_default();
        nodes_in(&wc_root, &unit, &sub, 0, &mut merged)?;
    }
    if !merged.values().any(|d| d.node.node_rev.is_some()) {
        return Err(Refusal::new(
            "没有带 revision 的节点",
            "推出来的节点里一个带服务器 revision 的都没有".to_string(),
        ));
    }
    let confirmed = dirs_hiding_unversioned(repo_root, &merged, only_ignored)?;
    Ok((merged.into_values().map(|d| d.node).collect(), confirmed))
}

/// 去重规则与 `read_node_status` 相同：已有带 revision 的、或新来的没有 revision，就留旧的。
fn merge(merged: &mut BTreeMap<String, Derived>, d: Derived) {
    match merged.get(&d.node.path) {
        Some(old) if old.node.node_rev.is_some() || d.node.node_rev.is_none() => {}
        _ => {
            merged.insert(d.node.path.clone(), d);
        }
    }
}

/// 推出来的节点里没有子孙的受控目录，磁盘上除 `.svn` 外还有东西时退回（[`node_statuses`] 的第一条差别）。
/// 目录在磁盘上不存在时没有东西可藏：svn 把它列成 missing，同样没有子项。
///
/// 有 `only_ignored` 时不在第一个这样的目录上退回，而是收齐了一次交给它确认
/// （[`node_statuses_confirming`]）。返回确认通过的目录个数。
fn dirs_hiding_unversioned(
    repo_root: &str,
    merged: &BTreeMap<String, Derived>,
    only_ignored: Option<OnlyIgnored>,
) -> std::result::Result<usize, Refusal> {
    // (目录, 磁盘上看到的第一个条目)：退回时写进日志
    let mut hiding: Vec<(String, String)> = Vec::new();
    for (path, d) in merged {
        if !d.dir || d.node.item == "external" {
            continue;
        }
        let prefix = format!("{path}/");
        let has_child = merged
            .range(prefix.clone()..)
            .next()
            .is_some_and(|(k, _)| k.starts_with(&prefix));
        if has_child {
            continue;
        }
        let entries = match std::fs::read_dir(Path::new(repo_root).join(path)) {
            Ok(it) => it,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(Refusal::new(
                    "读不了目录",
                    format!("读不了受控目录 `{path}`：{e}"),
                ))
            }
        };
        for ent in entries {
            let ent = ent
                .map_err(|e| Refusal::new("读不了目录", format!("读不了受控目录 `{path}`：{e}")))?;
            // Windows 上 `.SVN` 就是 `.svn`；别的平台上它是一个普通的未版本控制条目（独立 review 第 6 条）
            let name = ent.file_name();
            let is_admin = if cfg!(windows) {
                name.eq_ignore_ascii_case(".svn")
            } else {
                name == ".svn"
            };
            if !is_admin {
                let seen = name.to_string_lossy().to_string();
                if only_ignored.is_none() {
                    return Err(hidden(&[(path.clone(), seen)], None));
                }
                hiding.push((path.clone(), seen));
                break;
            }
        }
    }
    let Some(confirm) = only_ignored else {
        return Ok(0);
    };
    if hiding.is_empty() {
        return Ok(0);
    }
    let dirs: Vec<String> = hiding.iter().map(|(p, _)| p.clone()).collect();
    match confirm(&dirs) {
        Ok(true) => Ok(dirs.len()),
        Ok(false) => Err(hidden(&hiding, Some("svn 确认这些条目不全是被忽略的"))),
        Err(e) => Err(hidden(
            &hiding,
            Some(&format!("向 svn 确认是不是只有被忽略的条目时出错：{e}")),
        )),
    }
}

/// 「受控目录里只有 svn 不管的条目」的退回。`why` 是确认的结论；没有确认时为 `None`，原因与原来逐字相同。
fn hidden(dirs: &[(String, String)], why: Option<&str>) -> Refusal {
    let (path, seen) = &dirs[0];
    let mut detail = format!("受控目录 `{path}` 里没有受控的子项，却有 `{seen}`");
    if dirs.len() > 1 {
        detail.push_str(&format!("（共 {} 个这样的目录）", dirs.len()));
    }
    if let Some(why) = why {
        detail.push_str(&format!("；{why}"));
    }
    Refusal::new("受控目录里只有 svn 不管的条目", detail)
}

/// NODES 的一行（[`nodes_in`]）。
struct NodeRow {
    relpath: String,
    op_depth: i64,
    presence: String,
    kind: String,
    revision: Option<i64>,
    changed: Option<i64>,
    author: Option<String>,
    repos_id: Option<i64>,
    repos_path: Option<String>,
    depth: Option<String>,
    file_external: Option<i64>,
}

/// 一个 wc.db 的子树快照（同一个读事务里读出）。
struct WcSnapshot {
    rows: Vec<NodeRow>,
    /// (relpath, presence, kind)
    externals: Vec<(String, String, String)>,
    changelists: BTreeMap<String, String>,
}

/// `wc_root` 这个工作副本里 `sub` 子树的节点，路径换成以 `unit` 起头的仓库相对路径，并进 `merged`；
/// 目录 external 递归进它自己的 wc.db。
fn nodes_in(
    wc_root: &str,
    unit: &str,
    sub: &str,
    depth: usize,
    merged: &mut BTreeMap<String, Derived>,
) -> std::result::Result<(), Refusal> {
    if depth > MAX_EXTERNAL_DEPTH {
        return Err(Refusal::new(
            "external 嵌套太深",
            format!("external 嵌套超过 {MAX_EXTERNAL_DEPTH} 层：`{unit}`"),
        ));
    }
    let db = open(&Path::new(wc_root).join(".svn").join("wc.db"))
        .map_err(|e| Refusal::new("打不开 wc.db", e))?;
    let snap =
        query_nodes(&db, sub).map_err(|e| Refusal::new("查询 wc.db 失败", e.to_string()))??;
    let repo_rel = |relpath: &str| repo_relative(unit, sub, relpath);

    // 按路径分组，组内按 op_depth 升序（查询已排好）
    let mut groups: Vec<(&str, Vec<&NodeRow>)> = Vec::new();
    for r in &snap.rows {
        match groups.last_mut() {
            Some((p, layers)) if *p == r.relpath => layers.push(r),
            _ => groups.push((r.relpath.as_str(), vec![r])),
        }
    }
    let root_base = groups
        .iter()
        .find(|(p, _)| *p == sub)
        .and_then(|(_, layers)| layers.iter().find(|l| l.op_depth == 0).copied());
    let (Some(root_repos), Some(root_path)) = (
        root_base
            .filter(|r| r.presence == "normal")
            .and_then(|r| r.repos_id),
        root_base.and_then(|r| r.repos_path.clone()),
    ) else {
        return Err(Refusal::new(
            "单元的根认不出",
            format!("单元的根 `{unit}` 在 wc.db 的 BASE 里不是一个正常的节点"),
        ));
    };

    for (relpath, layers) in &groups {
        let top = layers[layers.len() - 1];
        if top.kind != "file" && top.kind != "dir" {
            return Err(Refusal::new(
                "认不出的 kind",
                format!("`{relpath}` 的 kind 是 {}", top.kind),
            ));
        }
        let base = layers.iter().find(|l| l.op_depth == 0).copied();
        let work: Vec<&NodeRow> = layers.iter().filter(|l| l.op_depth > 0).copied().collect();
        if let Some(b) = base.filter(|b| b.presence == "normal") {
            check_base_row(b, sub, root_repos, &root_path)?;
        }
        let path = repo_rel(relpath);
        let item_from_base =
            |item: &str, b: &NodeRow| -> std::result::Result<NodeStatus, Refusal> {
                let rev = |v: Option<i64>| v.and_then(|r| u64::try_from(r).ok());
                let (Some(n), Some(c)) = (rev(b.revision), rev(b.changed)) else {
                    return Err(Refusal::new(
                        "节点没有 revision",
                        format!("`{relpath}` 在 BASE 里没有 revision"),
                    ));
                };
                Ok(node(&path, item, Some(n), Some(c), b.author.clone(), false))
            };
        let derived = match (base, work.as_slice()) {
            (Some(b), []) => match b.presence.as_str() {
                "normal" => Some(item_from_base("normal", b)?),
                // svn status 不列它们（实测）
                "excluded" | "not-present" => None,
                other => {
                    return Err(Refusal::new(
                        "认不出的 presence",
                        format!("`{relpath}` 在 wc.db 里是 {other}"),
                    ))
                }
            },
            // svn rm：BASE 之上全是 base-deleted（目录删掉时每个子项都有一层）
            (Some(b), w)
                if b.presence == "normal" && w.iter().all(|l| l.presence == "base-deleted") =>
            {
                Some(item_from_base("deleted", b)?)
            }
            // svn add：只有一层本地 normal、没有仓库位置
            (None, [w]) if w.presence == "normal" && w.repos_path.is_none() => {
                Some(node(&path, "added", None, None, None, false))
            }
            // svn cp：只有一层本地 normal、仓库位置是复制源。复制根报 added，复制进来的子项报 normal
            // （实测），都 copied、没有 node_rev，commit 是复制源的
            (None, [w]) if w.presence == "normal" => {
                let own_depth = i64::try_from(relpath.split('/').count()).unwrap_or(i64::MAX);
                let item = if w.op_depth == own_depth {
                    "added"
                } else {
                    "normal"
                };
                let commit = w.changed.and_then(|c| u64::try_from(c).ok());
                Some(node(&path, item, None, commit, w.author.clone(), true))
            }
            _ => {
                return Err(Refusal::new(
                    "替换或叠了几层的本地改动",
                    format!("`{relpath}` 在 wc.db 里有 {} 层", layers.len()),
                ))
            }
        };
        if let Some(mut n) = derived {
            n.changelist = snap.changelists.get(*relpath).cloned();
            merge(
                merged,
                Derived {
                    node: n,
                    dir: top.kind == "dir",
                },
            );
        }
    }

    for (relpath, presence, kind) in &snap.externals {
        match kind.as_str() {
            "dir" => {}
            "file" => {
                return Err(Refusal::new(
                    "file external",
                    format!("`{relpath}` 是 file external"),
                ))
            }
            other => {
                return Err(Refusal::new(
                    "认不出的 kind",
                    format!("external `{relpath}` 的 kind 是 {other}"),
                ))
            }
        }
        let ext_abs = format!("{wc_root}/{relpath}");
        if presence != "normal" || !Path::new(&ext_abs).join(".svn").join("wc.db").is_file() {
            return Err(Refusal::new(
                "没检出的目录 external",
                format!("目录 external `{relpath}` 没有检出（presence {presence}）"),
            ));
        }
        let ext_path = repo_rel(relpath);
        // 外层 status 列的标记：没有 revision，随后被它自己工作副本里的根节点替换
        merge(
            merged,
            Derived {
                node: node(&ext_path, "external", None, None, None, false),
                dir: true,
            },
        );
        nodes_in(&ext_abs, &ext_path, "", depth + 1, merged)?;
    }
    Ok(())
}

/// BASE 里正常的一行：不是 file external、没被 switch、目录是全深度。
fn check_base_row(
    b: &NodeRow,
    sub: &str,
    root_repos: i64,
    root_path: &str,
) -> std::result::Result<(), Refusal> {
    if b.file_external.is_some() {
        return Err(Refusal::new(
            "file external",
            format!("`{}` 是 file external", b.relpath),
        ));
    }
    let rel = if sub.is_empty() {
        b.relpath.as_str()
    } else {
        b.relpath[sub.len()..].trim_start_matches('/')
    };
    let expect = match (root_path.is_empty(), rel.is_empty()) {
        (_, true) => root_path.to_string(),
        (true, false) => rel.to_string(),
        (false, false) => format!("{root_path}/{rel}"),
    };
    if b.repos_id != Some(root_repos) || b.repos_path.as_deref() != Some(expect.as_str()) {
        return Err(Refusal::new(
            "switch",
            format!("`{}` 被 switch 到了别处", b.relpath),
        ));
    }
    if b.kind == "dir" && b.depth.as_deref() != Some("infinity") {
        return Err(Refusal::new(
            "稀疏目录",
            format!(
                "`{}` 是稀疏检出（depth={}）",
                b.relpath,
                b.depth.as_deref().unwrap_or("?")
            ),
        ));
    }
    Ok(())
}

fn node(
    path: &str,
    item: &str,
    node_rev: Option<u64>,
    commit_rev: Option<u64>,
    author: Option<String>,
    copied: bool,
) -> NodeStatus {
    NodeStatus {
        path: path.to_string(),
        item: item.to_string(),
        node_rev,
        commit_rev,
        author: author.filter(|a| !a.is_empty()),
        wc_locked: false,
        tree_conflicted: false,
        copied,
        changelist: None,
    }
}

/// [`nodes_in`] 的查询本体。外层 `Err` 是 SQLite 报的错，内层 `Err` 是认不出来。
fn query_nodes(
    db: &Connection,
    sub: &str,
) -> rusqlite::Result<std::result::Result<WcSnapshot, Refusal>> {
    let tx = db.unchecked_transaction()?;
    let format: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if format != FORMAT {
        return Ok(Err(Refusal::new(
            "工作副本格式",
            format!("工作副本格式是 {format}，只认 {FORMAT}"),
        )));
    }
    let pending: Option<i64> = tx
        .query_row("SELECT 1 FROM work_queue LIMIT 1", [], |r| r.get(0))
        .optional()?;
    if pending.is_some() {
        return Ok(Err(Refusal::new(
            "WORK_QUEUE 非空",
            "有没做完的操作（WORK_QUEUE 非空）".to_string(),
        )));
    }
    let ids: Vec<i64> = tx
        .prepare("SELECT id FROM wcroot WHERE local_abspath IS NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let [wc_id] = ids[..] else {
        return Ok(Err(Refusal::new(
            "WCROOT 不止一个",
            format!("WCROOT 里有 {} 个根", ids.len()),
        )));
    };
    // 写锁：判定要报准确的锁位置（`wc_locked`），交给 svn。不分子树，理由同 [`query_shape`]
    let locked: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM wc_lock WHERE wc_id = ?1 LIMIT 1",
            [wc_id],
            |r| r.get(0),
        )
        .optional()?;
    if locked.is_some() {
        return Ok(Err(Refusal::new(
            "工作副本被锁着",
            "有 svn 操作正在进行或中途被杀（WC_LOCK 非空）".to_string(),
        )));
    }
    let conflict: Option<String> = tx
        .query_row(&conflict_sql(sub), rusqlite::params![wc_id, sub], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(p) = conflict {
        return Ok(Err(Refusal::new("冲突", format!("`{p}` 有冲突"))));
    }
    let moved: Option<String> = tx
        .query_row(&moved_sql(sub), rusqlite::params![wc_id, sub], |r| r.get(0))
        .optional()?;
    if let Some(p) = moved {
        return Ok(Err(Refusal::new("move", format!("`{p}` 是 svn mv 的一端"))));
    }
    let rows: Vec<NodeRow> = tx
        .prepare(&all_rows_sql(sub))?
        .query_map(rusqlite::params![wc_id, sub], |r| {
            Ok(NodeRow {
                relpath: r.get(0)?,
                op_depth: r.get(1)?,
                presence: r.get(2)?,
                kind: r.get(3)?,
                revision: r.get(4)?,
                changed: r.get(5)?,
                author: r.get(6)?,
                repos_id: r.get(7)?,
                repos_path: r.get(8)?,
                depth: r.get(9)?,
                file_external: r.get(10)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let externals: Vec<(String, String, String)> = tx
        .prepare(&format!(
            "SELECT local_relpath, presence, kind FROM externals WHERE wc_id = ?1 AND {} \
             AND local_relpath <> ?2 ORDER BY local_relpath",
            in_subtree(sub)
        ))?
        .query_map(rusqlite::params![wc_id, sub], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let changelists: BTreeMap<String, String> = tx
        .prepare(&changelist_sql(sub))?
        .query_map(rusqlite::params![wc_id, sub], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Ok(WcSnapshot {
        rows,
        externals,
        changelists,
    }))
}

/// [`query_nodes`] 的 move（任一端）。
fn moved_sql(sub: &str) -> String {
    format!(
        "SELECT local_relpath FROM nodes WHERE wc_id = ?1 \
         AND (moved_here IS NOT NULL OR moved_to IS NOT NULL) AND {} LIMIT 1",
        in_subtree(sub)
    )
}

/// [`query_nodes`] 的全部节点行（每层一行）。
fn all_rows_sql(sub: &str) -> String {
    format!(
        "SELECT local_relpath, op_depth, presence, kind, revision, changed_revision, \
         changed_author, repos_id, repos_path, depth, file_external FROM nodes \
         WHERE wc_id = ?1 AND {} ORDER BY local_relpath, op_depth",
        in_subtree(sub)
    )
}

/// wc.db 里的 `relpath`（相对工作副本根）换成仓库相对：单元那一段用调用方给的写法（svn info
/// 的 entry path 也是照抄 target），往下的部分用 wc.db 的。
fn repo_relative(unit: &str, sub: &str, relpath: &str) -> String {
    let unit = norm(unit);
    let rest = if sub.is_empty() {
        relpath
    } else {
        relpath[sub.len()..].trim_start_matches('/')
    };
    if rest.is_empty() {
        unit
    } else {
        format!("{unit}/{rest}")
    }
}

fn norm(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_string()
}

/// `path` 相对 `root` 的部分（`root` 本身是空串）；不在底下返回 `None`。Windows 上不区分
/// 大小写（盘符、用户打开仓库时的写法都可能与 svn 记的不同）。
fn within(path: &str, root: &str) -> Option<String> {
    let mut p = path.chars();
    for r in root.chars() {
        let c = p.next()?;
        if !same_char(c, r) {
            return None;
        }
    }
    let rest: String = p.collect();
    if rest.is_empty() {
        Some(String::new())
    } else {
        rest.strip_prefix('/').map(str::to_string)
    }
}

fn same_char(a: char, b: char) -> bool {
    if cfg!(windows) {
        a == b || a.to_lowercase().eq(b.to_lowercase())
    } else {
        a == b
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // 测试里 unwrap 即断言，见 clippy.toml
    use super::*;

    /// svn 1.14.2（SlikSvn）新检出的 wc.db 里 NODES、ACTUAL_NODE 的表与索引，以及 svn 自己装进
    /// `sqlite_stat1` 的统计（2026-11-24 从真实 wc.db 导出）。查询计划取决于这两样，缺一样测的就不是现场
    const SCHEMA: &str = "
        CREATE TABLE NODES (wc_id INTEGER NOT NULL, local_relpath TEXT NOT NULL,
          op_depth INTEGER NOT NULL, parent_relpath TEXT, repos_id INTEGER, repos_path TEXT,
          revision INTEGER, presence TEXT NOT NULL, moved_here INTEGER, moved_to TEXT,
          kind TEXT NOT NULL, properties BLOB, depth TEXT, checksum TEXT, symlink_target TEXT,
          changed_revision INTEGER, changed_date INTEGER, changed_author TEXT,
          translated_size INTEGER, last_mod_time INTEGER, dav_cache BLOB, file_external INTEGER,
          inherited_props BLOB, PRIMARY KEY (wc_id, local_relpath, op_depth));
        CREATE UNIQUE INDEX I_NODES_PARENT ON NODES (wc_id, parent_relpath, local_relpath, op_depth);
        CREATE UNIQUE INDEX I_NODES_MOVED ON NODES (wc_id, moved_to, op_depth);
        CREATE TABLE ACTUAL_NODE (wc_id INTEGER NOT NULL, local_relpath TEXT NOT NULL,
          parent_relpath TEXT, properties BLOB, conflict_old TEXT, conflict_new TEXT,
          conflict_working TEXT, prop_reject TEXT, changelist TEXT, text_mod TEXT,
          tree_conflict_data TEXT, conflict_data BLOB, older_checksum TEXT, left_checksum TEXT,
          right_checksum TEXT, PRIMARY KEY (wc_id, local_relpath));
        CREATE UNIQUE INDEX I_ACTUAL_PARENT ON ACTUAL_NODE (wc_id, parent_relpath, local_relpath);
        CREATE TABLE EXTERNALS (wc_id INTEGER NOT NULL, local_relpath TEXT NOT NULL,
          parent_relpath TEXT NOT NULL, repos_id INTEGER NOT NULL, presence TEXT NOT NULL,
          kind TEXT NOT NULL, def_local_relpath TEXT NOT NULL, def_repos_relpath TEXT NOT NULL,
          def_operational_revision TEXT, def_revision TEXT, PRIMARY KEY (wc_id, local_relpath));
        CREATE UNIQUE INDEX I_EXTERNALS_DEFINED ON EXTERNALS (wc_id, def_local_relpath, local_relpath);
        ANALYZE sqlite_master;
        INSERT INTO sqlite_stat1 VALUES
          ('NODES', 'sqlite_autoindex_NODES_1', '8000 8000 2 1'),
          ('NODES', 'I_NODES_PARENT', '8000 8000 10 2 1'),
          ('NODES', 'I_NODES_MOVED', '8000 8000 1 1'),
          ('ACTUAL_NODE', 'sqlite_autoindex_ACTUAL_NODE_1', '8000 8000 1'),
          ('ACTUAL_NODE', 'I_ACTUAL_PARENT', '8000 8000 10 1'),
          ('EXTERNALS', 'sqlite_autoindex_EXTERNALS_1', '100 100 1'),
          ('EXTERNALS', 'I_EXTERNALS_DEFINED', '100 100 3 1');
    ";

    /// 建库后关掉重开：统计在打开连接、读 schema 时才装进查询规划器。
    fn wc_db(dir: &tempfile::TempDir, paths: &[&str]) -> Connection {
        let file = dir.path().join("wc.db");
        {
            let db = Connection::open(&file).unwrap();
            db.execute_batch(SCHEMA).unwrap();
            for p in paths {
                db.execute(
                    "INSERT INTO nodes (wc_id, local_relpath, op_depth, presence, kind) \
                     VALUES (1, ?1, 0, 'excluded', 'file')",
                    [p],
                )
                .unwrap();
            }
        }
        Connection::open(&file).unwrap()
    }

    fn plan(db: &Connection, sql: &str) -> String {
        db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(rusqlite::params![1, "Code"], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join(" | ")
    }

    #[test]
    fn subtree_queries_use_the_primary_key_range() {
        let dir = tempfile::tempdir().unwrap();
        let db = wc_db(&dir, &[]);
        for (what, sql, index) in [
            ("excluded", excluded_sql("Code"), "sqlite_autoindex_NODES_1"),
            ("working", working_sql("Code"), "sqlite_autoindex_NODES_1"),
            (
                "conflict",
                conflict_sql("Code"),
                "sqlite_autoindex_ACTUAL_NODE_1",
            ),
            (
                "base rows",
                base_rows_sql("Code"),
                "sqlite_autoindex_NODES_1",
            ),
            (
                "changelist",
                changelist_sql("Code"),
                "sqlite_autoindex_ACTUAL_NODE_1",
            ),
            (
                "externals",
                externals_sql("Code"),
                "sqlite_autoindex_EXTERNALS_1",
            ),
        ] {
            let p = plan(&db, &sql);
            // 只取外层那一行：`TOP` 的关联子查询本来就按 (wc_id, local_relpath) 等值查
            let outer = p.split(" | ").next().unwrap_or_default();
            assert!(
                outer.contains(index)
                    && outer.contains("local_relpath>?")
                    && outer.contains("local_relpath<?"),
                "{what} 没走主键区间：{p}"
            );
        }
    }

    #[test]
    fn subtree_is_the_root_itself_and_what_is_below_it() {
        let dir = tempfile::tempdir().unwrap();
        let all = [
            "",
            "Code",
            "Code/A.cs",
            "Code/Sub/B.cs",
            "Code-x/C.cs",
            "Code.x",
            "Code0",
            "Codex",
            "Other/Code/D.cs",
        ];
        let db = wc_db(&dir, &all);
        let rows = |sub: &str| -> Vec<String> {
            db.prepare(&excluded_sql(sub))
                .unwrap()
                .query_map(rusqlite::params![1, sub], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        assert_eq!(rows("Code"), ["Code", "Code/A.cs", "Code/Sub/B.cs"]);
        assert_eq!(rows("Code/Sub"), ["Code/Sub/B.cs"]);
        let mut sorted = all.map(str::to_string).to_vec();
        sorted.sort();
        assert_eq!(rows(""), sorted, "空串是整个工作副本");
    }

    #[test]
    fn within_root() {
        assert_eq!(within("C:/w/Code", "C:/w").as_deref(), Some("Code"));
        assert_eq!(within("C:/w", "C:/w").as_deref(), Some(""));
        assert_eq!(within("C:/w2/Code", "C:/w"), None, "前缀不是一整段");
        assert_eq!(within("C:/", "C:/w"), None);
        if cfg!(windows) {
            assert_eq!(within("c:/W/Code", "C:/w").as_deref(), Some("Code"));
        }
    }

    #[test]
    fn parent_dir_stops_at_the_drive_or_share_root() {
        assert_eq!(parent_dir("C:/w/Code"), Some("C:/w"));
        assert_eq!(parent_dir("C:/w"), Some("C:"));
        assert_eq!(parent_dir("C:"), None);
        assert_eq!(parent_dir("//server/share/repo"), Some("//server/share"));
        assert_eq!(
            parent_dir("//server/share"),
            None,
            "不能截到 //server 或空串"
        );
        assert_eq!(parent_dir("//?/C:/w"), Some("//?/C:"));
        assert_eq!(parent_dir("/home/u"), Some("/home"));
        assert_eq!(parent_dir("/home"), None);
    }

    #[test]
    fn repo_relative_paths() {
        assert_eq!(repo_relative("Code", "Code", "Code/Deep"), "Code/Deep");
        assert_eq!(
            repo_relative("Code/Deep", "Code/Deep", "Code/Deep/D.cs"),
            "Code/Deep/D.cs"
        );
        assert_eq!(repo_relative("Code/Vendor", "", "V.cs"), "Code/Vendor/V.cs");
        assert_eq!(repo_relative("Code", "Code", "Code"), "Code");
    }
}
