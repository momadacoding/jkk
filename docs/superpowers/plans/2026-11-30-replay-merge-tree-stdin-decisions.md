# 重放合并改用一个 `git merge-tree --stdin` 进程 — 决策日志

对应计划 `2026-11-30-replay-merge-tree-stdin.md`。

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| T0 worktree、计划与本文件 | 完成 | 本文件、计划 | `git log --oneline -3` 基点 3446ac0 |
| T1 `GitLineSession` | 未开始 | | |
| T2 `replay_onto` 接会话 | 未开始 | | |
| T3 对照测试 | 未开始 | | |
| T4 进程预算测试 | 未开始 | | |
| T5 全量验证、review、Draft PR | 未开始 | | |
| T6 装机实测 | 待发版 | | |

## T0

### 偏离计划

无。以下三条是计划相对**原报告**的偏离，按计划要求记在这里，review 时逐条核对：

- 交互式会话不走 `run_git*`（AGENTS.md §7.3）：一次性的封装做不了逐行交互。会话放在 `git_cli.rs`、复用 `git_command`，
  不在调用点自己起进程。
- 报告写「Drop 里必要时 kill」，本计划改成不 kill：经 `cmd\git.exe` 启动器起的 git，kill 只杀得掉启动器，真正的
  git.exe 会留成孤儿。关 stdin 后 `merge-tree --stdin` 自己退出，卡住时与现在的单次调用一样没有超时。
- 报告写「`require_oid` 已保证一行里只有 OID」。实际 `replay_onto` 内不校验：`onto` 由调用方间接查过
  （交付 `commits_between(base)`、跟进 `all_committed(new)`），其余来自 git 的输出。本计划改成每行写入前校验三个 OID。

### 计划没写的坑

- 计划写好时放在主工作区（未提交），开 worktree 后拷进来随分支提交。主工作区那份未跟踪的副本要等用户删掉，否则合并后
  `git pull` 会因为未跟踪文件挡路而拒绝。

### 为什么这么改是安全的

T0 只有文档。
