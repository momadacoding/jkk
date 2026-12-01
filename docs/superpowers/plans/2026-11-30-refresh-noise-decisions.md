# 2026-11-30 刷新噪声：fsmonitor cookie、svnlog 缓存与缺数据处的打点 —— 决策日志

输入是 2026-11-30 的自动跟进性能分析（0.10.5 `--perf` 日志，不在仓库里）和对它的核对。没有单独的计划文件：
范围是「修能确认的、缺数据的加打点」，按下面的 Task 拆。

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| T1 `.git/fsmonitor--daemon/` 不叫醒刷新 | 完成 | `watch.rs` `is_relevant`；单测 1 + Windows watcher 实测 1（先红后绿） | `cargo test --lib` 232/232 |
| T2 `.git/mygitclient-svnlog*` 不叫醒刷新 | 完成 | `watch.rs` `is_relevant`；单测 1（先红后绿） | 同上 |
| T3 打点：仓库的 `core.fsmonitor`、挂起期间攒下的批次 | 完成 | `watch start` 记录（`meta.fsmonitor`: unset/off/daemon/hook/unknown）；`repo-changed cause` 加 `meta.duringSuspend` | 同上；fmt / clippy 干净 |
| T4 打点：跟进带回判定被拒的原因 | 完成 | `svnSync.ts` `followedSyncRefusal`；`applyFollowedSync` mark（`applied`、`reason`: writtenSinceFollow/stampsUnknown/pendingOtherHead/otherRepo/notCarried） | `pnpm build`；`pnpm test` 2161/2161 |
| 收尾 | 完成 | 独立 review（`/code-review high`）修复；Draft PR | `cargo test --test svn_follow` 144/144；review 修复后 `cargo test --lib` 232/232、fmt / clippy 干净 |

## 独立 review（`/code-review high`）

| 条目 | 级别 | 处理 |
|---|---|---|
| `repo_fsmonitor` 测试断言 `unset`，开发机全局开了 `core.fsmonitor` 就红 | important | **修**：只断言仓库本地层设的值（本地盖过全局），不再断言 `unset` |
| Windows daemon 实测在不支持 daemon 的环境报红 | nit | **修**：先轮询 `git fsmonitor--daemon status` 最多 10 秒，起不来就打印原因跳过；本机实测走的是正常路径 |
| `/fsmonitor--daemon` 子串会误伤名字里带它的 ref、reflog | nit | **修**：`is_fsmonitor_daemon_path` 只认 `.git/` 或 `.git/worktrees/<名字>/` 那一层；单测补 ref、reflog、worktree HEAD |
| 自己解析布尔与 git 不一致（只写键名、整数） | nit | **修**：改用 libgit2 的 `get_bool`，解析不成布尔才算 hook；单测覆盖 `2`、`-1`、只写键名 |
| `duringSuspend` 按收到时刻判，会漏记 | nit | 注释与本日志写明它是**下限**；不改，够判断「有没有、多不多」 |
| bare 仓库的 worktree、`--separate-git-dir` 下 gitdir 不叫 `.git`，过滤全不生效 | pre_existing | 不在本 PR：`is_relevant` 整体按字面 `/.git/` 判断，是已有的布局缺口。跟进项 |
| `svn_log_cache::cache_path` 在 linked worktree 里 `.git` 是文件，写缓存失败 | pre_existing | 不在本 PR，跟进项 |

## 报告核对（动手前）

| 报告的说法 | 核对结果 |
|---|---|
| `is_relevant` 没排除 `.git/fsmonitor--daemon/` | 属实，cookie 文件走到最后一行返回 `true` |
| H1：刷新本身触发 fsmonitor、形成回路 | **fixture 实测成立**（Git 2.51.2.windows.1，`core.fsmonitor=true`）：`ls-files -z` 4 条、`check-attr` 3 条 cookie 事件；`worktree list`、`rev-parse` 0 条。每次 `repo-changed` 前端都调 `check_merge_drivers`（`repoStore.ts` 的 `repo-changed` 监听），它正跑这两条命令，所以不需要外部 IDE 也能自己转起来。`read_status` 走 libgit2，不碰 fsmonitor |
| svnlog 缓存写在 `.git/` 下、没被排除 | 属实，`svn_log_cache::cache_path` 与 `write_cache` 的临时文件都直接在 `.git/` 下 |
| `canApplyFollowedSync` 三个拒绝条件 | 属实 |
| `check_sync_with_nodes` 在 `svn_follow.rs` | 小偏差：定义在 `svn_sync.rs`，`svn_follow.rs` 调用它 |
| P3：「刚跟进成功时跳过 `tsvn_hooks_status` 的冲突扫描」 | **前提错**。那里的 `conflicts` 是 TortoiseSVN 注册表里钩子条目的冲突（`plan_registration`），不是 SVN 冲突；它的开销在 `registration_roots` → `enumerate_wcs`。本轮不改 |
| P1：sync-lock 在恢复监听后补一轮刷新 | 机制比报告说的宽：watcher 只在**发**事件时看挂起，挂起期间收到的事件照样攒进这一批；最后一条落在恢复前 300ms 内，恢复后就会多发一次，不限于锁文件。现场有没有发生没有数据，本轮只加打点（T3） |

## T1 `.git/fsmonitor--daemon/` 不叫醒刷新

- 为什么安全：daemon 的 cookie / socket 不影响任何面板；真有改动时 index、HEAD、refs 各有自己的事件（单测照常断言相关）。
  匹配 `/fsmonitor--daemon` 只在 `.git` 分支里，工作区里同名目录不受影响（单测覆盖）。linked worktree 的 gitdir 在
  `.git/worktrees/<名字>/`，同一条规则挡住。
- 计划没写的坑：Windows watcher 实测里 daemon 拿着目录句柄，测试必须在 Drop 里 `git fsmonitor--daemon stop`，否则临时目录删不掉。
- 验收（现场）：带 `--perf` 跑，`repo-changed cause` 里不再出现 cookie 路径；`watch start` 的 `fsmonitor` 应为 `daemon`，否则 H1 在现场不成立。

## T2 `.git/mygitclient-svnlog*` 不叫醒刷新

- 为什么安全：缓存只给历史面板，写它的 `svn_fetch_log` 返回后前端自己更新面板。另一个实例写缓存时本实例的历史面板要等下次拉取，与失焦快照同样的取舍。

## T3 打点：仓库的 `core.fsmonitor`、挂起期间攒下的批次

- 只记录、不改行为。`duringSuspend` 为 true 的条数多，再考虑抑制挂起结束后的尾巴（报告 P1 的锁事件部分）。
- hook 形式的 `core.fsmonitor` 值是路径，只记种类。

## T4 打点：跟进带回判定被拒的原因

- `canApplyFollowedSync` 改为 `followedSyncRefusal(...) === null`，判断顺序不变；vitest 逐项比对两者一致。
- 拿到数据后按报告 §5.4 决定 carry 的修法；本轮不改写回条件。
