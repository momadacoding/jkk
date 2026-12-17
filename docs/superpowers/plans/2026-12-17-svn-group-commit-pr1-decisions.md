# 按组提交到 SVN（PR1）实现日志

计划：`2026-12-17-svn-group-commit-pr1.md`；设计：`../specs/2026-12-17-svn-group-commit-design.md`。
按 AGENTS.md §2.1：进度总账每完成一个 Task 立即更新；决策条目覆盖「偏离计划」「计划的错误」「计划没写的坑」「为什么这么改是安全的」四类。

## 进度总账

| Task | 内容 | 状态 | 产出文件 | 验证 |
|---|---|---|---|---|
| T0 | 实测 | 完成 | `src-tauri/tests/svn_group_commit_probe.rs`；`src-tauri/src/attention.rs`（Linux 编译） | `cargo test --test svn_group_commit_probe` 8/8；基线 `svn_follow_hooks` 57/57；`cargo fmt --check` 过；`cargo clippy --lib --test svn_group_commit_probe` 无告警 |
| T1 | 候选提交与 T / F | 完成 | `src-tauri/src/engine/svn_group_commit.rs`；`src-tauri/tests/svn_group_commit.rs` | 14 个用例通过 |
| T2 | 预检 | 完成 | 同上 + `svn_xml::parse_out_of_date`、`commands/svn_sync.rs` 两个只读命令 | `svn_group_commit` 31/31（另有 1 个 Windows 专用）；`out_of_date` 单测 2/2；`commands_are_async` 过；fmt、clippy（lib + 本计划测试）无告警 |
| T3 | 提交流程 G1–G5、恢复 | 未开始 | | |
| T3b | 跟进读按组提交记录（Task 0 新增） | 未开始 | | |
| T4 | 其他流程对 `GroupCommit` journal 的处理 | 未开始 | | |
| T5 | 前端纯逻辑 | 未开始 | | |
| T6 | store 与弹框 | 未开始 | | |
| T7 | 收尾、实机、独立 review | 未开始 | | |

## 决策条目

### 写计划时（2026-12-17）

- **偏离设计**：spec §4.2 第 4 步写「对不上时先自动跟进」。计划改为预检保持只读，返回 `BaselineBehind`，由前端调用现有的 `svn_follow` 后重跑预检。原因：预检是只读命令，不能顺带移动分支；跟进可能冲突，冲突框只有前端能弹。用户看到的效果相同（点 `先跟进` 一次）。
- **偏离设计**：spec §4.3 G5「触发一次自动跟进」改为前端在 `svn_group_commit` 返回后调 `svn_follow`（不是 `svn_follow_auto`）。原因：`svn_follow_auto` 受设置开关控制，关掉时会跳过；按组提交是用户主动操作，跟进必须发生。
- **计划没写的坑（预先记下）**：现有 `svn_sync_out::wrong_flow` 等处的 `_ =>` 分支文案是「更新流程」，新 flow 不加分支会落进去给出错误指引。计划 Task 4 专门处理。
- **为什么安全（设计层面）**：见 spec §8。实现层面的论证在各 Task 完成时补。

### Task 0（2026-12-17，Linux 容器：git 2.43.0、svn 1.14.3）

实测环境与用户机器（Windows、git 2.55）不同：Windows 路径与 git 版本差异要在用户机器上补测（Task 7）。

- **计划没写的坑（阻断级）：用 TortoiseSVN 式事件交给跟进，会丢 U 的改动。** 顺序 S1 → U1 → S2、U1 与 S2 改相邻行、
  钩子健康并写了 Pre / Post 事件时，跟进 `Done`，把 S1、U1、S2 **三个都**换成 SVN 版本并丢掉，分支上没有了 U1 的改动
  （只剩磁盘上有）。原因：`supersede_safe` 在三方合并有冲突时「按 SVN 版本是最终版放行」（F2 ① 的前提），按组提交恰好
  违反这个前提：U 的改动故意不在 SVN 上。同样形状没有钩子时停在冲突框，「用磁盘上的内容跟进」不可用（三个提交改过它）：
  安全，但用户卡住。不相邻时两种都 `Done` 且正确（U1 留下、S 丢掉、末端树 == 提交前 HEAD）。
- **偏离计划 / 设计（由上一条决定）**：按组提交**不写** TortoiseSVN 事件，也不加 `TsvnEvent.source` 字段（spec §4.3 G3 / G5、
  §4.5 第 1 条作废）。改为写自己的记录 `{opid, rev, paths = F, head = 提交时的 HEAD, commits = S}`，跟进不论钩子是否健康都读：
  - 加一路 F2 ① 线索（`head` 与当前分支的公共祖先，路径 = F 里这次跟进带进来、且新基线里不早于 rev 的那些）；
  - F 的路径上，**不在 S 里、且改过这条路径**的提交一律按「没通过」处理（不换，之后的提交在这条路径上也被挡），覆盖其他所有线索
    （快照、钩子事件、整条换）。提交 OID 在两次之间被改写过（标仅本地等）时它不在 S 里，于是照常重放：方向安全。
  - 新增计划 Task 3b 实现，用例：本文件 Step 2 的相邻情形在有钩子、无钩子两种下都 `Done`，分支只剩 U1，末端树 == 提交前 HEAD。
- **实测结论**：
  - Step 1（一组一段、另一组另一段）：有钩子 + 事件、无钩子（作者是我）两种，跟进都 `Done`，分支只剩另一组，末端树 == 提交前 HEAD，
    磁盘不动。
  - Step 3：`svn info --xml` 的 `<entry revision>` 就是逐文件的工作副本 revision，混合时各不相同，可直接与 `BaseMap::rev_of` 比。
    `svn status -u --xml --depth=empty -- <文件>`：过期文件的 `<entry>` 里有 `<repos-status item="modified">`；**不过期的文件
    `<target>` 里根本没有 `<entry>`**（不是 `item="none"`）。**XML 属性顺序不固定**（同一次输出里两个 entry 的 `path` / `revision`
    先后相反），解析必须按名字取属性。
  - Step 4：新增文件在已受控目录里：`svn add --depth=empty` 后 `svn revert --depth=empty` 只撤销登记、文件留在磁盘；在未受控的
    新目录里：只把文件当提交目标，svn 拒绝，目录必须同时作为目标（`commit_targets` 已经这样做：父目录在前）。
  - Step 5（LuaLS 耗时）：容器里没有用户项目，留待用户机器（PR3 前）。
- **计划的错误**：计划 Global Constraints 里写「`TsvnEvent` 只加可选字段」、Task 3 的 `source` 字段与「事件来源」测试，按上面作废。
- **环境（不是计划内容，记下以免误判）**：本仓库此前只在 Windows 上编译，`attention.rs` 调用只有 Windows 才有的
  `set_overlay_icon`，Linux 上整个 crate 编不过。用 `#[cfg(windows)]` 包住那一段（行为在 Windows 上不变）。这是为了能在容器里跑
  测试，不是按组提交的功能改动，PR 正文单独说明。
- **环境：Linux 上 `cargo clippy --all-targets` 本来就过不了**（与本计划无关，未改）：`tests/svn_recheck_wcdb.rs` 引用了只在 Windows
  上编译的 fixture `svn_repo_interrupted_update`（`#[cfg(windows)]`），另有 `git_remote.rs` 两处 Linux 上的 dead_code 警告。容器里
  clippy 只跑 `--lib` 加本计划的测试目标；完整的 `cargo clippy --all-targets` 留到用户的 Windows 机器上跑（Task 7）。
- **为什么安全**：Task 0 只加测试文件与一处 `cfg`；fixture 全在 `TempDir`，没碰任何真实仓库。

### Task 1–2（2026-12-17）

- **偏离计划**：`GroupFile` 的变化字段叫 `status`（`A` / `M`），不是计划里的 `change: FileChange` 枚举：与 `DeliverChange.status` 同一写法，前端少一层映射。
- **偏离计划**：`compute_target` 与 `Target` 是 `pub`（计划写 `pub(crate)`）：集成测试在 crate 外，仓库里同类函数也是这样开的。
- **偏离计划**：不复用 `svn_sync_out_check::changed_files`。它在第一个问题上就报错、文案是「交付」；按组提交要把所有问题列成阻断项一次给出，
  所以自己 `git diff --name-status`，白名单判断复用 `WScope::filter`。另加两种阻断：`OutsideWhitelist`（`git add -f` 进来的白名单外文件）、
  S 改过而 U 之后删掉的文件（HEAD 里没有，写回无从写起）并入 `Unsupported`。
- **计划没写的坑**：
  - `svn status` 不带 `-v` 时，没改过的受控文件**不出现在输出里**。查「新增文件在工作副本里是否已经受控」时漏了 `-v`，已受控的文件被当成
    未受控放行（用例 `baseline_behind_when_the_added_file_is_already_versioned` 抓到，已修）。
  - 同步锁在非 Windows 上没有跨进程语义，`svn_lock::probe` 恒为 `Free`（模块文档已写）。「持锁时拒绝」的用例因此只在 Windows 上编译
    （`#[cfg(windows)]`），容器里没跑，留到用户机器。
  - 设计 §10 用例 14（revision 相同、内容不同）没有写成 fixture：要伪造一个与工作副本 revision 相同、内容不同的基线提交，代价大。内容比对
    这条代码在每个「可以提交」的用例里都走到了（必须判成相同）；判成不同的分支没有用例覆盖，独立 review 时请留意。
- **为什么安全**：预检只读。`svn status -u` 只读服务器；所有 svn 调用经 `run_svn_targets`（空 target 不起进程）并加 `@` peg 后缀；
  `blobs_at` 空路径不起 git（空 pathspec 等于全部），路径按字面匹配（`--literal-pathspecs`）。
