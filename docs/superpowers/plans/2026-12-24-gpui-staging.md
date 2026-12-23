# GPUI 迁移阶段 2：暂存与提交

> 规格：`docs/superpowers/specs/2026-12-19-gpui-migration-design.md` 阶段 2。进入条件 T2（中文输入法）已于 2026-12-20 通过。
> 实现日志：[2026-12-24-gpui-staging-decisions.md](2026-12-24-gpui-staging-decisions.md)

**目标**：在 GPUI 窗口里看工作区改动、暂存、取消暂存、提交、丢弃，规则与 Tauri 版相同。

**结构**：写操作一律走 `jkk_core::vcs::backend_for(path)`，不直接调 git，SVN 混合仓库的护栏才不会漏。选中、提交门槛、确认文案这些判断放 `gpui/view`（不依赖 gpui，可单测），`gpui/app` 只画和接事件。提交详情与本地改动共用同一个 diff 面板。

## 分三个 PR

| PR | Task | 产出 | 验证 |
|---|---|---|---|
| 1 | 1 选中逻辑 | `gpui/view/src/changes/selection.rs`，对应 `src/engine/fileSelection.ts` | 移植 `tests/vitest/` 里对应的用例 |
| 1 | 2 暂存冲突文件的确认文案 | `gpui/view/src/changes/confirm.rs`，对应 `describeStageConflicts` | 同上 |
| 1 | 3 抽出 diff 面板 | `gpui/app/src/diff_pane.rs`，从 `detail.rs` 拆出 | 提交详情行为不变，真实窗口核对 |
| 1 | 4 本地改动视图 | `gpui/app/src/local_changes.rs`：Unstaged / Staged 两棵树、多选、Stage / Unstage | 临时 fixture 仓库，真实窗口 |
| 1 | 5 验证与 review | 日志 | `gpui/` 三项检查、独立 review |
| 2 | 6 提交门槛与说明 | `gpui/view/src/changes/commit.rs`，对应 `commitGate`、`buildCommitMessage`、`commitKeys.ts` | 移植用例 |
| 2 | 7 提交框 | subject / description / Amend / 按钮，Ctrl+Enter | 真实窗口，含中文输入法组字时按 Enter |
| 2 | 8 验证与 review | 日志 | 同 Task 5 |
| 3 | 9 丢弃 | 右键菜单与 Delete 键、确认框，对应 `describeDiscard`、`discardShortcut` | 空路径、未跟踪、已暂存、部分失败四种情形 |
| 3 | 10 验证与 review | 日志 | 同 Task 5 |

丢弃单独放最后：它是唯一会删掉用户数据的操作，要单独 review。

## 必须守住的规则

- **空路径列表什么都不做。** 引擎已经拦了（`GitBackend::{stage,unstage}`、`ops::discard`），界面在调用前再拦一次，并给引擎的三个入口核对已有的空列表用例，缺的补上。
- **选中不跨区**；收起的目录里看不见的文件不能留在选中里；选中展开的文件夹 = 它下面的全部文件。
- **暂存还有冲突标记的文件要先确认**，冲突信息没读到时同样要确认；取消就整批不暂存。
- **写 index 前登记**（`repo_watch` 的自己写 index 登记），写完自己刷新状态；成功失败都刷新，因为 `git add` 可能写进去一部分再报错。
- **同一时间只跑一个写操作**：写的时候按钮置灰，重复点击不排队。
- **换仓库时**，旧仓库迟到的结果不能写进新仓库的界面，也不能让提交说明串过去。
- **提交失败时说明不清空**；提交途中不能再提交一次。

## 重点复核的输入

1. 刷新恰好发生在按下与松开之间：动作按路径算，不按行号算。
2. 同一个文件两个区都有：右侧显示的是选中所在那个区的 diff。
3. 文件名含 `[1]`、空格、中文，或以 `-` 开头：只动这一个文件。
4. 还没有任何提交的仓库：能暂存、取消暂存、首次提交，Amend 不可用。
5. 上万个改动文件：全选、Stage All 不卡界面，查找用集合。

## 不做

- 外部合并工具、冲突整个取一边、保留或删除的二选一（阶段 3）。冲突文件只标出来并说明去正式版处理。
- **SVN 混合仓库里提交**（阶段 4）。正式版提交前会检查「SVN 新内容还没跟进」，这套检查还没搬过来；没有它，别人的改动会被记成你的提交。这类仓库里提交按钮不可用并写明原因，暂存与取消暂存照常。
- 文件历史、Blame、在文件管理器中打开、按 hunk 或按行暂存。
