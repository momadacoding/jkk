# 更新少弹框 实现计划

> 设计：`docs/superpowers/specs/2026-12-05-update-fewer-dialogs-design.md`。
> 进度与决策：`2026-12-06-update-fewer-dialogs-decisions.md`（同目录）。
> 主会话直接施工（`superpowers:executing-plans` 的做法），每个 Task 先写失败测试再改代码。

## Task 0 fixture 实测

在 scratchpad 的临时仓库里用真实 `svn`（SlikSvn 1.14.2）跑，结论写进 decisions：

1. 白名单外文件：本地改 + 服务器删 → 树冲突的 `svn info --xml` 形状。
2. 白名单外目录：改目录里的文件 + 服务器删整个目录。
3. 白名单内非 W 文件（`Code/x.psd`）树冲突：临时放行，看 S6–S7 录基线（Task 1 里用一次性测试做）。
4. 白名单上级目录的树冲突（Task 1 的测试覆盖）。
5. `svn update` 不丢本地改动：自动合并、文本冲突、二进制冲突、改 + 删、改 + 替换、属性冲突、未加入 SVN + 新增。
6. 冲突还在时再跑 `svn update --accept postpone` 的退出码（旧记录「继续」的前提）。

## Task 1 A1 放行规则（Rust）

- `svn_conflict.rs`：`SvnConflict` 加 `stops_update`；新函数 `touches_whitelist(path, roots)`（等于 / 之下 / 上级，忽略大小写）；`read_conflicts` 拿 `WScope::roots()` 算它。
- `svn_sync_in.rs::from_stashed`：`!c.resolvable` → `c.stops_update`；`on_update_conflict` 与 `describe_groups` 按 `stops_update` 分组。
- 测试（`src-tauri/tests/svn_sync_in.rs`）：
  - 改写 `a_tree_conflict_rolls_back` → 白名单外文件 / 目录树冲突照常完成，回到 work、基线推进、冲突留在工作副本。
  - 改写 `a_tree_conflict_keeps_the_record_when_git_files_were_updated` → 场景挪到白名单内（`Code/x.psd`），断言不变。
  - 新增：白名单内非 W 文件树冲突停下；白名单目录本身 / 上级目录的树冲突停下。
  - 单测（`svn_conflict.rs` 内）：`touches_whitelist` 的等于、之下、上级、无关、大小写不同、`Code` 与 `CodeX` 不混。

## Task 2 A2 树冲突说明与列表文案

- Rust：`svn_xml.rs` 解析 `<tree-conflict operation action reason kind>`；`SvnConflict` 加 `tree_detail: Option<TreeDetail>`；`list_conflicts` 对树冲突条目一并 `svn info`。单测用 Task 0 抓到的 XML。
- 前端：`SvnConflict` 类型加 `stopsUpdate`、`treeDetail`；`svnConflicts.ts` 的 `kindOf` / 新 `treeNote` / `intro` / `refusedNote` / `notes`。vitest 覆盖设计 §5.2 表里每一行和兜底。
- 冲突列表组件里把 `treeNote` 显示在行下面。

## Task 3 A3 去掉确认清单

- Rust：删 `SyncInPreview.outside_changes`、`SyncInExpect.confirmed_outside`、unseen 检查与 `sync_in_needs_reconfirm`；`svn_sync_check.rs` 只删 outside 收集；改所有构造 `SyncInExpect` 的测试（交付侧同名字段不动）；`svn_backend.rs` 的 JSON 形状测试。
- 前端：`svnSyncIn.ts`（类型、`describeSyncInPreview`、`expectFromPreview`、`needsFreshPreview`）；`svnSyncFlow.ts` 的 `svnUpdate` 去掉重新预览循环；相关 vitest。
- `pnpm tauri dev` 真实窗口里对 fixture 混合仓库点一次「更新」。

## Task 4 B 恢复框

- `syncRecovery.ts`：模型加 `conflicts`（只要 `stopsUpdate`）、`detailsOpen` 规则、冲突清空后的下一步、「继续」再失败的短文案。
- `SyncRecoveryDialog.tsx`：三层版式；`loadConflicts` prop；窗口获焦时重读（single-flight）。
- `RepoTab.tsx` 传 `loadConflicts`；`svnSyncFlow.ts` 两处不叠框。
- 测试：`syncRecovery.test.ts`、`SyncRecoveryDialog.test.tsx`（jsdom）、`svnSyncFlow.test.ts`；`tests/layout` 的恢复框场景加长冲突清单，跑 `pnpm test:layout`。

## Task 4b B2 停住时的改动提醒

- Rust：`from_stashed` 在 `fresh = false`、S4 不干净时不回退，报 `sync_in_edited_while_stranded`（当前仍在冲突的路径单独说）；新只读命令 `svn_sync_stranded_edits`：记录在、HEAD 在基线上时返回 `dirty_w_files` 减去当前冲突路径。fixture 测试：停在冲突上的现场改一个 W-file → 命令列出它、「继续」报新码且记录保留；Revert 后「继续」走完。
- 前端：store 加 `svnSyncStrandedEdits`；RepoTab 在恢复框开着时收到 `repo-changed` 调它（single-flight），结果传给恢复框第 1 层顶部。vitest 覆盖有改动、无改动、命令失败。
- 新命令在 `pnpm tauri dev` 真实窗口里实测 invoke 通。

## Task 5 验证与 review

- 前端：`pnpm build`、`pnpm test`、`pnpm test:layout`。Rust（`src-tauri/`）：`cargo fmt --check`、`cargo clippy --all-targets`、`cargo test`（按测试二进制分批，避免内存回收）。
- 独立 review（AGENTS.md §13），先读 decisions 的「偏离计划」。
- 提交、推送、开 Draft PR（正文 `Closes` 不适用：没有 issue）。
