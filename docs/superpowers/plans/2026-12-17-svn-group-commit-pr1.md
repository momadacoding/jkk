# 按组提交到 SVN（PR1：分组、预检、提交、恢复、前端）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 混合仓库里选一组本地提交（commit 说明前缀 `[组名]`），只把这一组改到的文件提交到 SVN；同一文件里别的组的改动留在磁盘和分支上。PR1 只含 L0 文本依赖检查，L1–L4 在 PR2、PR3。

**Architecture:** 后端新模块 `svn_group_commit.rs` 做预检（只读）与提交（G1–G5），复用 `svn_replay`（算 T）、`svn_sync_out`（`commit_targets`、`classify_commit_failure`）、`svn_stage`（svn 登记与撤销）、`svn_restore_local_only` 的写文件方式。提交后写一条按组提交记录，跟进据此只换 S 的提交（Task 3b；Task 0 实测决定不用 TortoiseSVN 事件）。journal 加一个 flow `GroupCommit`，恢复走现有的未收尾横幅。前端分组、默认提交说明、视图状态是 `src/engine/svnGroupCommit.ts` 里的纯函数；`GroupCommitDialog.tsx` 一个弹框两个视图（确认 / 结果）。提交成功后由前端发起一次 `svn_follow`。

**Tech Stack:** Rust（git2 读、git CLI / svn CLI 写，cargo test + SVN fixture）、React 18 + TypeScript（vitest、@testing-library/react）、Playwright 布局测试。

**Spec:** `docs/superpowers/specs/2026-12-17-svn-group-commit-design.md`（下文「spec §x」）

## Global Constraints

- 不新增 npm 包或 crate（tree-sitter 在 PR2）。
- 不改任何现有 Tauri 命令的签名。新命令一律 `#[tauri::command(async)]`（`src-tauri/tests/commands_are_async.rs` 会查），注册在 `src-tauri/src/lib.rs`；写操作的命令包在 `svn_sync.rs` 的 `with_watch_suspended` 里（它负责 watcher 挂起、`repo-changed`、changelist settle / recheck）。
- **绝不带空目标调 `svn commit`**：目标只经 `commit_targets` 产生，它对空清单返回错误；参数固定含 `--depth=empty`，`--` 之后接路径。
- 磁盘写入只发生在 F 上；写前核对 == HEAD blob，写回前核对 == T blob。任何一步不等就不写，列进报告。
- journal「写前」：任何改动落地之前 journal 已落盘（`svn_journal.rs` 模块头）；拿到 `svn_lock` 才读写 journal。
- 新 phase 的线序名写进 `tests/svn_journal.rs::every_phase_uses_the_exact_string_from_the_spec`。
- 不写 TortoiseSVN 事件（Task 0：事件会让跟进在冲突时把 U 的提交也换掉）。跟进的改动只加「按组提交记录」这一路，不改其他线索的行为。
- 文案：入口按钮 `按组提交…`；弹框标题 `按组提交到 SVN`；主按钮 `提交到 SVN`；未分组 `未分组`；仅本地 `仅本地，不参与`；基线落后 `先跟进`；结果标题 `已提交 r${rev}`。
- `askConfirm(` 只能出现在 `src/components/Toolbar.tsx`（`dialogGuards.test.ts`）。弹框带 `dialog-overlay`，Esc 走 `useFocusTrap`；新弹框在 `tests/layout/scenarios.ts` 与 `tests/layout/harness.tsx` 加超长场景并跑 `pnpm test:layout`。
- 新文件里 `src/` 内用相对路径导入，`tests/` 里用 `@/`；单引号、尾随逗号；注释中文、写为什么。
- 所有 git / svn 写操作的验证只在临时 fixture 仓库里做（`src-tauri/tests/common/svn_fixtures.rs`）。fixture、测试、文档里的名字一律用占位（`featureA`、`main.lua`、`r1240`），AGENTS.md §11.1。
- 执行前在本目录建 `2026-12-17-svn-group-commit-pr1-decisions.md`（已建），每完成一个 Task 更新。

## Review Focus

1. **多交**：F 里某文件的 pristine ≠ BASE 时绝不能发出 commit（spec §4.2 第 4 步）。→ Task 2 用例「TortoiseSVN 单独更新过该文件、跟进没跑」。
2. **空目标与目标越界**：commit 目标恰好是 F（加新增文件的父目录），不多不少。→ Task 3 断言 `svn log -v` 里的路径集合。
3. **写回覆盖外部修改**：G3 期间文件被改，G4 不能覆盖。→ Task 3 探针用例。
4. **别的流程看到 `GroupCommit` journal**：更新、交付、跟进、基线重建必须拒绝并给出正确文案，不能套用「更新流程」的处理。→ Task 4 逐个入口测试。
5. **跟进衔接**：提交后跟进的分支末端树 == 提交前 HEAD，S 的提交消失、U 的保留；U 与 S 相邻时 U 绝不能被换掉（Task 0 实测的丢改动）。→ Task 3b 用例，有钩子与没钩子两种都跑。
6. **结果未知**（svn 退出非零但可能已提交）：不能当成被拒处理掉事件。→ Task 3、Task 4。
7. **Windows 路径**：F 里的路径是仓库相对、正斜杠；写文件时拼接到 Windows 路径不出错，大小写只差的两个路径不能被当成同一个。→ Task 2 纯函数用例。

---

### Task 0: 实测（决策日志，不写产品代码）

**Files:**
- Create: `src-tauri/tests/svn_group_commit_probe.rs`（实测用例，之后保留为回归测试）
- Modify: `docs/superpowers/plans/2026-12-17-svn-group-commit-pr1-decisions.md`

在 `svn_repo()` / `hybrid_with_colleague()` 的基础上，用真实 git / svn 手工走一遍「按组提交」，不经 jkk 的新代码，记录实际行为：

- [ ] **Step 1：部分提交后跟进**。`main.lua` 两段改动 A（1–5 行）、B（20–25 行），分别提交 git `[featureA]`、`[featureB]`。手工：磁盘写成 BASE+A → `svn commit main.lua` → 磁盘写回 A+B → 调 `follow(repo, opid)`。断言：分支只剩 `[featureB]`，末端树 == 提交前 HEAD，磁盘没被写。
- [ ] **Step 2：S1 → U1 → S2 顺序**（都改 `main.lua`，S2 与 U1 不相邻 / 相邻各一例）。记录 `supersede_safe` 的 safe / refused / blocked 结论与重放是否冲突；相邻时确认冲突框数据能被「用磁盘上的内容跟进」（`follow_with_disk`）解决。
- [ ] **Step 3：混合工作副本里的 `svn info` 与 `svn status -u`**。对一个只单独 `svn update` 过的文件、一个被同事改过的文件，分别记录：`svn info --xml` 的 `entry@revision` / `commit@revision`、`svn status -u --xml --depth=empty <f>` 的 `repos-status`。决定 Task 2 用哪个字段与 `BaseMap::rev_of` 比较。
- [ ] **Step 4：新增文件**：父目录已受控 / 未受控两种，`svn_stage::stage` + `commit_targets` 的产出与提交后状态。被拒时 `svn revert --depth=empty` 撤销登记后磁盘文件仍在。
- [ ] **Step 5：用户机器上复测 LuaLS 库模式耗时**（只记录，供 PR3）。本容器做不了时在决策日志里写「待用户机器」。
- [ ] **Step 6：记决策日志**：每条实测的命令、实际输出要点、与 spec 的差异（「计划没写的坑」）。

### Task 1: 后端：候选提交与 T / F 计算（纯读）

**Files:**
- Create: `src-tauri/src/engine/svn_group_commit.rs`
- Modify: `src-tauri/src/engine/mod.rs`
- Test: `src-tauri/tests/svn_group_commit.rs`

**Interfaces:**

```rust
/// `svn/base..HEAD` 里的一个本地提交，前端据此分组。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCandidate {
    pub oid: String,
    pub summary: String,      // 首行原文（含前缀）
    pub local_only: bool,
    pub time: i64,
}

pub fn group_candidates(repo: &str) -> Result<Vec<GroupCandidate>>;

/// 按原顺序把 `selected` 重放到基线上。`selected` 必须是 `svn/base..HEAD` 的子集，且不含仅本地提交。
pub(crate) enum Target {
    Tree { tree: String, files: Vec<GroupFile> },
    /// L0：S 自己重放冲突（S 依赖 U 加的行，或相邻）
    Conflict { files: Vec<String>, commit: String },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupFile {
    pub path: String,               // 仓库相对、正斜杠
    pub change: FileChange,         // Modified | Added（Deleted / Renamed 在预检被拒）
    pub head_blob: String,
    pub target_blob: String,
}

pub(crate) fn compute_target(repo: &str, baseline: &str, selected: &[String]) -> Result<Target>;
```

- [ ] **Step 1：失败测试**：`candidates_list_commits_after_baseline_in_order`、`candidates_mark_local_only`、`target_of_one_group_contains_only_its_hunks`（A、B 同改 `main.lua`，T 里只有 A）、`target_conflict_when_s_edits_lines_added_by_u`（L0）、`target_conflict_when_s_and_u_touch_adjacent_lines`（L0 已知误报，spec 用例 3）、`selected_outside_range_is_rejected`、`selected_local_only_is_rejected`、`empty_selection_is_rejected`。
- [ ] **Step 2：实现**：`commits_between(repo, baseline, "HEAD")` 列候选；`replay_onto` 依次重放 S（对象层，不碰磁盘）；F = `git diff-tree -r --no-renames -z baseline T`。不用 `--find-renames`：改名在 v1 按「删除 + 新增」出现，预检把删除拒掉即可。
- [ ] **Step 3：跑 `cargo test --test svn_group_commit`，全绿后更新决策日志。**

### Task 2: 后端：预检

**Files:**
- Modify: `src-tauri/src/engine/svn_group_commit.rs`
- Modify: `src-tauri/src/commands/svn_sync.rs`、`src-tauri/src/lib.rs`（注册）
- Test: `src-tauri/tests/svn_group_commit.rs`

**Interfaces:**

```rust
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCommitPreview {
    pub baseline_oid: String,
    pub head: String,
    pub branch: String,
    pub target_tree: Option<String>,   // 有阻断时为 None
    pub files: Vec<GroupFile>,
    pub blockers: Vec<Blocker>,        // 空 = 可以提交
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Blocker {
    TextConflict { files: Vec<String>, commit: String },   // L0
    BaselineBehind { files: Vec<String> },                 // 前端提供「先跟进」
    Stale { files: Vec<String> },                          // svn status -u 带 *
    Dirty { files: Vec<String> },                          // 磁盘 ≠ HEAD
    Unsupported { files: Vec<String> },                    // 删除 / 改名
    NoChanges,
    EolRuleMissing,
}

pub fn preview_group_commit(repo: &str, selected: &[String]) -> Result<GroupCommitPreview>;
```

命令（JS 侧参数名）：

| Rust | JS |
|---|---|
| `svn_group_commit_candidates(path: String)` | `invoke('svn_group_commit_candidates', { path })` |
| `svn_group_commit_preview(path: String, commits: Vec<String>)` | `invoke('svn_group_commit_preview', { path, commits })` |

两个都只读，不包 `with_watch_suspended`。

- [ ] **Step 1：失败测试**（每条一个 fixture）：
  - `preview_ok_for_a_mixed_revision_working_copy`（floor 之外有文件在更新的 revision，F 里的文件一致 → 无阻断。spec 用例 12）
  - `baseline_behind_when_tortoisesvn_updated_the_file_and_follow_has_not_run`（`svn update` 单个文件，不跟进 → `BaselineBehind`。spec 用例 13 的前半）
  - `baseline_behind_when_revision_matches_but_content_differs`（spec 用例 14，构造方式按 Task 0 Step 3 的结论）
  - `stale_when_colleague_changed_the_file`、`dirty_when_disk_differs_from_head`、`unsupported_on_delete`、`no_changes_when_group_is_net_empty`、`eol_rule_missing`
  - `blocked_while_journal_exists`、`blocked_while_git_rebasing`、`blocked_on_detached_head`
  - 纯函数：路径拼接对 Windows 形态（`C:\Users\a b\repo` + `Code/A.lua`）、两个只差大小写的路径不合并
- [ ] **Step 2：实现**，顺序与 spec §4.2 一致，便宜的先查、走网络的（`svn status -u`）最后查：
  1. 仓库类型、`svn_lock::is_held`、`svn_journal::read`、`check_git_idle`、`attached_branch`、换行规则（`svn_attributes::has_eol_rule`，与 `svn_restore_local_only` 同一判断）
  2. `compute_target`；冲突 → `TextConflict`，直接返回（后面的检查都依赖 T）
  3. F 为空 → `NoChanges`；删除 → `Unsupported`
  4. 基线核对：一次 `svn info --xml -- <F 中非新增的文件>`，revision 与 `BaseMap::rev_of` 比；revision 一致的再比内容（`svn_base_blobs` 缓存，未命中走 `svn_pristine`）
  5. 磁盘核对：`git hash-object --stdin-paths`（走 clean 过滤，与换行规则一致）对比 `head_blob`
  6. 过期：`svn status -u --xml --depth=empty -- <F>`
- [ ] **Step 3：跑 `cargo test --test svn_group_commit`、`cargo clippy --all-targets`，更新决策日志。**

### Task 3: 后端：提交流程 G1–G5

**Files:**
- Create: `src-tauri/src/engine/svn_group_record.rs`
- Modify: `src-tauri/src/engine/svn_group_commit.rs`、`src-tauri/src/engine/svn_journal.rs`
- Modify: `src-tauri/src/commands/svn_sync.rs`、`src-tauri/src/lib.rs`
- Test: `src-tauri/tests/svn_group_commit.rs`、`src-tauri/tests/svn_journal.rs`

**Interfaces:**

```rust
// svn_journal.rs
pub enum Flow { /* … */ GroupCommit }
pub enum Phase { /* … */ GroupWriting, GroupCommitting, GroupRestoring }   // "group-writing" / "group-committing" / "group-restoring"
pub struct Journal {
    /* … */
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupJournal>,
}
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupJournal {
    pub files: Vec<GroupFile>,
    pub wc_revs: BTreeMap<String, u64>,   // 提交前每个文件的工作副本 revision，恢复时判断提交发生没有
    pub commit_unknown: bool,
}

// svn_group_record.rs（新）：按组提交记录，跟进读（Task 3b）
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupRecord {
    pub version: u32,
    pub opid: String,
    pub rev: u64,
    pub at_ms: i64,
    pub head: String,            // 提交时的 HEAD
    pub paths: Vec<String>,      // F
    pub commits: Vec<String>,    // S：只有这些提交可以在 F 上换成 SVN 版本
}
pub fn write_record(repo: &str, r: &GroupRecord) -> Result<()>;   // .git/mygitclient/group-commits/<opid>.json，原子写
pub fn read_records(repo: &str) -> Vec<GroupRecord>;               // 读不懂的跳过
pub fn prune_records(repo: &str, done: &dyn Fn(&GroupRecord) -> bool, now_ms: i64);

// svn_group_commit.rs
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCommitExpect {
    pub commits: Vec<String>,
    pub head: String,
    pub baseline_oid: String,
    pub target_tree: String,
    pub files: Vec<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum GroupCommitOutcome {
    Committed { rev: u64, files: Vec<String>, not_restored: Vec<NotRestored> },
    Rejected { message: String },                         // 服务器没变，磁盘已写回
    Unknown { message: String, not_restored: Vec<NotRestored> }, // 拿不准，journal 保留
}
pub struct NotRestored { pub path: String, pub head_blob: String }   // 前端「对比」用

pub fn run_group_commit(repo: &str, expect: &GroupCommitExpect) -> Result<GroupCommitOutcome>;
pub fn run_group_commit_probed(repo: &str, expect: &GroupCommitExpect, probe: &dyn Probe) -> Result<GroupCommitOutcome>; // 测试注入崩溃 / 外部修改
pub fn resume_group_commit(repo: &str) -> Result<GroupCommitOutcome>;
```

命令：`svn_group_commit(handle, path, expect)` → `invoke('svn_group_commit', { path, expect })`；`svn_group_commit_continue(handle, path)` → `invoke('svn_group_commit_continue', { path })`。都包 `with_watch_suspended`。

- [ ] **Step 1：失败测试**（spec §10 用例 1、6–10、16，外加）：
  - `commits_only_group_a_and_keeps_b_on_disk`：服务器 `svn cat` 只含 A；磁盘 A+B；`svn log -v` 里的路径集合 == F；之后 `follow` → 分支只剩 B，末端树 == 提交前 HEAD
  - `external_edit_during_commit_is_not_overwritten`（探针在 G3 之后改文件）
  - `rejected_commit_restores_disk_and_removes_journal`（服务器预提交钩子拒绝）
  - `crash_after_writing_restores_on_resume`、`crash_after_commit_writes_post_event_on_resume`
  - `no_svn_process_when_target_list_is_empty`（绕过预检直接喂空 F，断言 `commit_targets` 报错且没起 svn）
  - `added_file_is_committed_and_unscheduled_on_rejection`
  - `s1_u1_s2_on_one_file`（Task 0 Step 2 的结论落成断言）
  - `expect_mismatch_refuses_before_touching_disk`（HEAD、基线或 T 与确认框看到的不同）
  - `record_is_written_with_s_and_f`、`no_tortoise_events_are_written`
  - `every_phase_uses_the_exact_string_from_the_spec` 补三条
- [ ] **Step 2：实现** spec §4.3：
  - G0：重跑 `preview_group_commit`，与 `expect` 逐项比（同 `svn_sync_out::verify_expect` 的做法），有阻断或不一致就拒绝，什么都没动
  - G1：`svn_lock::acquire` → 写 journal（`GroupWriting`，含 F 的 blob 与 `wc_revs`）→ `svn_changelist::record`
  - G2：逐个文件核对磁盘 == `head_blob` → 写 `target_blob` 的内容（与 `restore_local_only` 同一写法：`checkout-index` 经换行规则输出，再原子替换）→ 写后核对 == `target_blob`
  - 新增文件：沿用 `svn_stage.rs` 的 `snapshot` / `stage` 登记（父目录一起），撤销沿用交付的回滚
  - G3：phase `GroupCommitting` → `svn commit`，参数与 `svn_sync_out` D5 相同，目标来自 `commit_targets` → `classify_commit_failure`
  - G4：phase `GroupRestoring` → 每个文件磁盘 == `target_blob` 才写回 HEAD 内容，否则记入 `not_restored`
  - G5：写按组提交记录（rev、F、HEAD、S）→ 删 journal → 放锁
  - 结果未知：G4 照做，journal 留着且 `commit_unknown = true`
- [ ] **Step 3：恢复** `resume_group_commit`：磁盘按 spec §4.4 恢复；`svn info` 看 F 的 revision 是否超过 `wc_revs`，或 `svn log --with-revprop` 找 opid → 已提交 → 补写按组提交记录，未提交只恢复磁盘，拿不准不写记录（跟进照旧按自己的线索推断，冲突时停在冲突框，不会丢改动）。
- [ ] **Step 4：跑 `cargo fmt --check`、`cargo clippy --all-targets`、`cargo test`，更新决策日志。**

### Task 3b: 跟进读按组提交记录（Task 0 新增）

**Files:**
- Modify: `src-tauri/src/engine/svn_follow.rs`（`supersede_plan` 加参数、建线索处读记录、发布后清记录）
- Test: `src-tauri/tests/svn_group_commit_follow.rs`

**做法：**
- 建 `sources` 的地方（`reflog_sources` 之后）：对每条记录，路径取 F ∩ 这次带进来的变化（新基线里该文件的 revision ≥ `rev`）。
  非空时加一路 `SupersedeSource { from: "按组提交 r<rev>", head: merge_base(record.head, tip), paths }`，同时记
  `only: path → S`（同一路径多条记录时取并集）。
- `supersede_plan` 加参数 `only: &BTreeMap<String, BTreeSet<String>>`：对 chain 里每个提交 c，`deny = { p ∈ only : c ∉ only[p] 且 c 改过 p }`
  （`touched_paths`）。`deny` 从整条换（`forced`）里去掉，并按 `blocked` 传给 `supersede_safe`（改过 → refused，之后的提交在 p 上也被挡）。
  没有记录时 `only` 为空，行为与现在逐字节相同。
- 记录的清理：跟进发布后，F 的每条路径在新基线里的 revision 都 ≥ `rev` 的记录删掉；另有 14 天上限（与收件箱同一个数）。

- [ ] **Step 1：失败测试**：Task 0 Step 2 的相邻情形改用记录（不写事件），有钩子、无钩子都 `Done`，分支只剩 U1、末端树 == 提交前 HEAD；
  记录里的 S 被改写过 OID（`svn_set_local_only` 改写分支）→ 不换、照常重放，没有丢改动；没有记录时 `svn_follow_hooks` 全部用例不变；
  记录在跟进后被清掉、没跟进到的保留。
- [ ] **Step 2：实现。**
- [ ] **Step 3：跑 `cargo test --test svn_follow_hooks --test svn_follow --test svn_group_commit_follow`，更新决策日志。**

### Task 4: 后端：别的流程如何对待 `GroupCommit` journal

**Files:**
- Modify: `src-tauri/src/engine/svn_sync_out.rs`（`wrong_flow`）、`svn_sync_in.rs`、`svn_follow.rs`（`resume_follow` 的 flow 判断）、`src-tauri/src/commands/svn.rs`（`refuse_while_unfinished` 文案、`SyncState.unfinished`）
- Test: 各自现有的测试文件

- [ ] **Step 1：失败测试**：journal 是 `GroupCommit` 时，`run_sync_in`、`run_sync_out`、`follow`、`follow_auto`、`continue_sync`、`continue_sync_out`、`resume_follow`、`hold_for_baseline_move` 都拒绝，错误文案指向「按组提交没有收尾，请用横幅上的「恢复」」，且 journal 原样保留；`svn_changelist` 补挂在此期间跳过（`flow_in_progress` 已覆盖，补一条断言）。
- [ ] **Step 2：实现**：每处 `match flow` 加 `GroupCommit` 分支，不落进 `_ =>`（现有 `_` 的文案是「更新流程」）。
- [ ] **Step 3：跑 Rust 三件套，更新决策日志。**

### Task 5: 前端纯逻辑

**Files:**
- Create: `src/engine/svnGroupCommit.ts`
- Modify: `src/engine/svnJournal.ts`（认 `group_commit` flow 与新 phase）
- Test: `tests/vitest/svnGroupCommit.test.ts`、`tests/vitest/svnJournal.test.ts`

**Interfaces:**

```ts
export const UNGROUPED = ''
/** 首行 `[组名]` 前缀；组名去首尾空白，不能为空、不能含 `]`。没有前缀返回 UNGROUPED。 */
export function parseGroup(summary: string): string
export interface CommitGroup {
  name: string            // UNGROUPED 表示未分组
  commits: GroupCandidate[]   // 原顺序
  localOnly: GroupCandidate[] // 带这个前缀但仅本地的，只显示不参与
  latest: number
}
/** 有名字的组按最近提交时间倒序，未分组排最后；没有可提交提交的组不列。 */
export function buildGroups(candidates: GroupCandidate[]): CommitGroup[]
/** 默认提交说明：一个提交时用它的首行；多个时首行为组名，下面每个提交一行 `- 摘要`（去掉前缀）。 */
export function defaultMessage(group: string, commits: GroupCandidate[]): string
/** 阻断 → 界面文案与可用操作（先跟进 / 无）。 */
export function describeBlocker(b: Blocker): { text: string; action?: 'follow' }
```

- [ ] **Step 1：失败测试**：`parseGroup` 覆盖 `[featureA] x`、`  [ featureA ]x`、`[]x`、`[a]b]`、无前缀、只有前缀；`buildGroups` 覆盖排序、仅本地、未分组排最后、空输入；`defaultMessage` 单个 / 多个 / 空摘要；`describeBlocker` 每种一条；`svnJournal` 认出 `group_commit` 并给出横幅文案。
- [ ] **Step 2：实现，`pnpm test` 全绿，更新决策日志。**

### Task 6: 前端：store 与弹框

**Files:**
- Modify: `src/store/repoStore.ts`（四个 invoke）
- Create: `src/components/GroupCommitDialog.tsx`（`useGroupCommitDialog`，形状仿 `DeliverDialog.tsx`）
- Modify: `src/components/RepoTab.tsx`（入口、打开弹框、成功后调 `svn_follow`、横幅恢复按钮）、样式文件（以 `DeliverDialog` 用的为准）
- Modify: `tests/layout/scenarios.ts`、`tests/layout/harness.tsx`
- Test: `tests/vitest/GroupCommitDialog.test.tsx`（`// @vitest-environment jsdom`）

**界面设计：**

入口：混合仓库的工具栏 / 横幅里，「交付」旁边加 `按组提交…`。提交图右键一个带前缀的提交：`按组提交「featureA」…`，打开时预选该组。

确认视图（一个弹框，宽版）：

```text
┌ 按组提交到 SVN ─────────────────────────────────────────────┐
│ ┌ 组 ───────────┐  ┌ featureA · 3 个提交 ──────────────────┐ │
│ │● featureA   3 │  │ ☑ 1a2b3c4 加入口按钮                   │ │
│ │○ featureB   2 │  │ ☑ 5d6e7f8 入口按钮文案                 │ │
│ │               │  │ ☑ 9a0b1c2 修入口按钮位置               │ │
│ │○ 未分组     1 │  ├ 要提交的文件 2 ───────────────────────┤ │
│ │  仅本地 1     │  │ M Code/main.lua                         │ │
│ └───────────────┘  │ A Code/A.lua                            │ │
│                    ├ 检查 ───────────────────────────────────┤ │
│                    │ ✓ 文本依赖：没有冲突                     │ │
│                    ├ 提交说明 ───────────────────────────────┤ │
│                    │ [featureA] 加入口按钮                    │ │
│                    └─────────────────────────────────────────┘ │
│ 提交那几秒先别让 agent、IDE 或热重载碰这些文件。                 │
│                                         [取消] [提交到 SVN]    │
└─────────────────────────────────────────────────────────────────┘
```

- 左栏单选组；右栏提交默认全选，可去掉个别提交（去掉后重跑预检）。
- 预检进行中：文件区显示 `正在检查…`，主按钮不可用。
- 有阻断：在「检查」区逐条显示 `describeBlocker` 的文案与涉及的文件；`BaselineBehind` 旁边是 `先跟进` 按钮（调 `svn_follow`，成功后重跑预检；跟进冲突时走现有冲突框）；主按钮不可用，按钮旁一行写原因。
- 提交中：主按钮显示 `正在提交…`，弹框不能关。

结果视图（同一弹框切换）：

- `已提交 r1251（2 个文件）`；下面是跟进的结果摘要（跟进由前端在提交成功后发起，结果复用 `FollowReportDialog` 的摘要组件或文案）。
- `not_restored` 非空时：`这些文件提交期间被改过，没有写回` 列表，每行 `对比` 按钮（HEAD 版本对磁盘，复用现有 diff 视图）。
- `Rejected`：`SVN 拒绝了这次提交，磁盘已恢复原样` + svn 原话。`Unknown`：`拿不准这次提交有没有到服务器`，提示用横幅上的「恢复」。

- [ ] **Step 1：失败组件测试**：选组 → 调 preview 的参数；去掉一个提交 → 重新 preview；阻断时主按钮 disabled 且显示原因；`先跟进` 调 follow 后重跑 preview；提交中不能关；三种结局的结果视图；Esc 关闭（非提交中）。
- [ ] **Step 2：实现组件与 store**；`RepoTab` 接入口、右键菜单、横幅（`group_commit` flow 时显示 `恢复`，调 `svn_group_commit_continue`）。
- [ ] **Step 3：布局场景**：确认视图（30 个组、200 个文件、超长路径与提交说明）与结果视图（50 个 not_restored）各一个，`scenarios.ts` 与 `harness.tsx` 两处都加。
- [ ] **Step 4：跑 `pnpm build`、`pnpm test`、`pnpm test:layout`，更新决策日志。**

### Task 7: 收尾

- [ ] **Step 1：两侧全量**：`pnpm build`、`pnpm test`、`pnpm test:layout`；`src-tauri/` 下 `cargo fmt --check`、`cargo clippy --all-targets`、`cargo test`。
- [ ] **Step 2：`pnpm tauri dev` 实机**：新命令的 `snake_case` ↔ `camelCase` 真的通（AGENTS.md §7.3）；在临时 fixture 混合仓库上走一遍按组提交、被拒、恢复。截图用有头浏览器 / 真实窗口。
- [ ] **Step 3：独立 review**（AGENTS.md §4.1、§13），先读决策日志的「偏离计划」。修完高危问题。
- [ ] **Step 4：README / 用户文档**：在 SVN 相关章节加一段「按组提交」，并写 agent 说明文件里要加的那句前缀约定（spec §11 决定 1）。
- [ ] **Step 5：决策日志进度总账全部更新，随 PR 提交；PR 为 Draft。**
