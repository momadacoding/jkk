# 录制期间文件被改：换错误码并自动再试

> 实现日志：[2026-12-02-record-files-changed-decisions.md](2026-12-02-record-files-changed-decisions.md)（AGENTS.md §2.1）。

## 1. 背景

2026-12-02 18:51 自动跟进报「基线体检没通过」被拦下（jkk 0.10.6，SVN 1.14.5）。体检判得没错：跟进进行的那几秒里，导表工具把 3 个 `message.lua` 重写成了与服务器不同的内容；用户 18:53 在 TortoiseSVN 里撤销了改动。

缺陷有两个：

1. 撤销之后 jkk 不再自动跟进，过期的原因在横幅上挂了 29 分钟（19:22 手动跟进才过）。
2. 把「录制期间文件被改了」报成了「基线体检没通过」，看起来像基线坏了。

### 1.1 为什么只有这几秒里改才会被拦

跟进开始前就改过的文件，前置校验的 `svn status` 把它当脏文件，录制时换成 SVN 版本（进 `explained`），体检不比它。只有文件在全量 status（`svn_init.rs` 的 `run_preflight_with`）之后、体检的 `svn diff` 之前被改，才会进 `Health::Lying`。公司机器上这段约 5–6 秒。

### 1.2 为什么撤销之后不再自动跟进

- 现场键 = HEAD + SVN 判定（`src/engine/svnFollow.ts` 的 `autoFollowKey`），同一现场只试一次（`RepoTab.tsx` 的 `autoTried`）。
- 撤销不改 revision，判定内容不变，现场键也不变。
- 能把「试过」放掉的只有 `RECHECK_SKIPS`，目前只有 `svn_preflight_conflicted`。

## 2. 目标与非目标

- 目标：跟进期间文件被工具改写时，报「录制期间文件被改了」，并且不用人点就能自动跟进完：文件写完、或在 TortoiseSVN 里撤销之后都会再试。
- 目标：真正的基线问题照旧拦、照旧报 `svn_baseline_lying`、照旧只试一次。
- 非目标：不改体检本身的判据（`D \ S`）。
- 非目标：不改部分跟进第二遍的体检（`confirm_tombstones`）和真 Lying 文案里的 revision 写法。

## 3. 设计

### 3.1 后端：拦下时认出「录完之后被改了」

位置：`svn_init.rs` 的 `record_mixed_with`。体检得到 `Health::Lying { files }` 时，先对这批文件核对一次。某个文件算「被改了」的条件（任一成立）：

| 条件 | 怎么查 | 说明 |
|---|---|---|
| 在候选索引里，磁盘上没了 | 读文件元数据 | `git add` 之后被删 |
| 磁盘内容与录进候选索引的不同 | `git hash-object --stdin-paths`（过滤规则与 `git add` 相同），对比候选索引 `ls-files --stage` 的 blob | `git add` 之后被改 |
| SVN 现在说它有本地修改 | 对它所在单元的根跑 `svn status --xml --ignore-externals`（`run_svn_fresh`，不读扫描缓存），条目的 `item` 不是 `normal` | 录制用的 status 说它干净，现在不干净，说明是 status 之后改的 |

- 不在候选索引里的文件（墓碑对应的文件在服务器上又出现了）不算被改，按真 Lying 处理。
- 全部 Lying 文件都算被改了，才换成新错误码 `svn_record_files_changed`；有一个不算就照旧报 `svn_baseline_lying`，文案不变。核对本身失败也照旧报 `svn_baseline_lying`。
- 文案第一句先说要不要操作：「不用处理：有 N 个文件在录基线的这几秒里被改了（比如导表工具正在写），这次没用它们录基线。{tail}等它们写完再试一次就行。」后面用 `listed()` 列文件。
- 时序：跟进模式下体检与写树并行，核对放在 `join` 之后。体检闭包遇到 Lying 时返回带文件清单的内部结果，`join` 之后统一核对、再转成 `GitError`。
- 日志：`jkk.log` 写一条 info：「体检拦下 N 个文件，M 个在录制期间被改了（SVN 说有修改 a 个、内容与录入不同 b 个）」，最多带 5 个路径。
- 新错误码经 `prepare_auto` 原样成为 `Skipped.code`，不加命令、不改 invoke 签名。

### 3.2 前端：自动再试

- `src/engine/svnFollow.ts` 加 `FILES_CHANGED_SKIP = 'svn_record_files_changed'`，放进 `RECHECK_SKIPS`：被它拦下时把现场放掉。撤销改动会改 wc.db，判定重新写回后 effect 会再试。
- 定时重试（文件写完但没撤销、wc.db 也没变）：
  - 按现场键计数，存在 `RepoTab` 新加的 ref `autoRetry` 里，经 deps 传给 flow。
  - 计数 < 3：横幅原因末尾加「5 秒后自动再试。」；在 `handleAutoFollow` 的 `.then` 里（`exclusive` 外面，不挡按钮）`d.wait(5000)` 之后 `d.nudgeAutoFollow()`。
  - 第 3 次还被拦：不再定时，原因改成「已经自动试了 3 次，文件还在变。写完后点「跟进」；在 TortoiseSVN 里撤销改动后也会自动再试。」
  - 现场键变了时计数清零。
- 计数与文案是纯逻辑，放 `src/engine/svnFollow.ts`，补 vitest。

## 4. 任务

| Task | 内容 |
|---|---|
| 0 | `EnterWorktree`，建本计划与 decisions |
| 1 | 后端：失败测试（`tests/svn_follow.rs`、核对函数单测）→ 实现 → 日志 |
| 2 | 前端：`svnFollow.test.ts`、`svnSyncFlow.test.ts` 失败测试 → 实现 |
| 3 | 两侧验证、独立 review |

## 5. 验收（装到本机之后）

- 导表撞上跟进：perf 日志里第一次 `svn_follow_auto` 之后约 5 秒有第二次；`jkk.log` 有核对那一行；横幅不再出现「基线体检没通过」。
- 导表后在 TortoiseSVN 撤销：撤销后几秒内自动跟进。
- 平时跟进耗时不变：核对只在被拦下时跑。

## 6. 未决

- 真 Lying 的文案写的是 floor，被拦的文件实际比的是各自的 revision。要不要逐个文件写比的是哪个 revision？
- 部分跟进第二遍的体检也可能撞上导表，这次不改。
- 5 秒、3 次是估的，装上后看导表实际写多久再调。
