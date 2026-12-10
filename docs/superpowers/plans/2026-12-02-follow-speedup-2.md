# 跟进提速第二轮：复核走 wc.db、supersede 核对批量读 blob、报告带提交说明

> 来源：2026-12-02 使用报告（仓库 Client，2026-12-01 10:58 到 12-02 14:26 的 9 次跟进，perf 日志与 jkk.log）。
> 用户选了 ①、②、提交说明三项；④（中途有新提交时提前重来）复算后最多省约 0.3 s，不做，见第 5 节。
> 决策与进度：[`2026-12-02-follow-speedup-2-decisions.md`](2026-12-02-follow-speedup-2-decisions.md)。

## 1. 现场证据（摘要）

12-02 14:25 那次跟进 33.3 s：第 1 遍在发布前复核发现用户刚交了 r17729，作废（13.8 s）；第 2 遍 19.5 s。第 2 遍里：

| 阶段 | 耗时 | 进程数 | 主要花在 |
|---|---|---|---|
| supersede 核对 | 3.7 s | 38 | 28 个 `cat-file`、7 个 `merge-file`、2 个 `hash-object`，每个 57–200 ms |
| 发布前复核 | 1.55 s | 2 | wc.db 退回 0.29 s，再跑全量 `svn status` 0.81 s + 解析 0.19 s |

- 9 次跟进的复核**全部**退回 `svn status`，类别都是「受控目录里只有 svn 不管的条目」，路径每次是同一个：
  `Assets/Wwise/Editor/ProjectData`，里面只有两个**被忽略**的文件（`svn status --no-ignore` 列成 `I`）。
- 报告里被丢弃的 commit 只显示 hash（`svnFollow.ts:1040`），分组名也只有 `commit <hash>`（`:766`）。

## 2. 目标与非目标

| 目标 | 非目标 |
|---|---|
| 只含被忽略条目的受控目录不再让复核整次退回；结论与 svn 路径逐项相同 | 不放宽「只含 unversioned 条目的目录」那条退回 |
| supersede 核对读 blob 的进程数不随文件数增长 | 不改核对规则、不换 libgit2、不动 `merge-file` |
| 跟进完成报告与冲突框里出现 commit 的地方带提交说明 | 不改 Tauri 命令签名，不新增 invoke |

## 3. 设计

### 3.1 ① 复核：只含被忽略条目的受控目录照样走 wc.db

不变量：wc.db 推出的节点在 `compute_map` 与 `judge_nodes` 的投影上与 svn 路径逐项相同（`tests/svn_recheck_wcdb.rs` 的 `assert_equivalent`）。

1. `dirs_hiding_unversioned` 遇到「推出来没有子孙、磁盘上却有非 `.svn` 条目」的受控目录，先收集起来，不立即退回。
2. 新增 `svn_wcdb::node_statuses_confirming(repo_root, whitelist, only_ignored)`。`only_ignored` 收到这些目录（仓库相对路径），回答「除自身外是不是只有被忽略的条目」。原来的 `node_statuses` 等于传一个永远回答 `false` 的确认函数，行为与现在相同。
3. 真实的确认函数放 `svn_nodes::only_ignored_below(repo, dirs)`：对这些目录跑
   `svn status --xml --no-ignore --depth immediates <目录@…>`（`run_svn_fresh`，不进扫描缓存；`chunk_targets` 分批）。
   - **路径**：纯 ASCII 目录从仓库根传相对路径，每个过 `peg_safe`（目录名里的 `@`）。含非 ASCII 字符的目录在目录里面跑、不带 target（ACP 1252 的机器上相对路径里的中文也会变成 `?`，见决策日志 Task 1），超过 8 个直接退回。
   - 解析用 `parse_status_entries`（路径已归一成正斜杠），比较前去掉尾部 `/`。路径等于目录本身的条目跳过（包括只改了属性的目录自身）；其余每一条都必须是 `item="ignored"`。
4. 确认没通过或命令出错：照旧整次退回，类别不变；日志里写明是哪一种。
5. 性能记录 `wc.db node status` 加 `confirmedDirs`。

为什么安全：

- 「是不是被忽略」由 svn 按同一份配置判断（`svn:ignore`、`svn:global-ignores`、config 的 `global-ignores`），jkk 不重写忽略规则。
- svn 路径（`read_node_status`）本来就丢掉 `ignored`（`svn_nodes.rs:66`），所以这种目录在 svn 路径下同样没有子项，`dir_revs` 同样不把它当目录。
- 确认在磁盘列表之后、持同步锁时跑；期间新冒出的文件会被列成 `?` → 退回。
- `svn rm --keep-local` 留下的文件是 `deleted`（受控），不是本节处理的形态；只剩 unversioned 文件的目录列成 `?` → 照旧退回（PR-2 决策日志第 43 行的顾虑仍被挡住）。
- `svn_wcdb` 仍不起 svn 进程：svn 调用在调用方给的闭包里。

收益：复核 1.5–1.9 s → wc.db 0.29 s + 一次 `svn status --depth immediates`。后者**未实测**，同一日志里 `svn info` 一次 0.47 s，验收按实测定。

### 3.2 ② supersede 核对：整段只起两次 cat-file

在 `supersede_plan` 的循环之前预读，循环与核对规则不变：

1. 收集：对 chain 里会调 `supersede_safe` 的 commit，按 `supersede_safe` 的前置过滤算出要核对的三个 blob。**过滤抽成一个函数两边共用**，不复制。不看 `blocked`：多读几个 blob 不影响结论。
2. 一次 `git cat-file --batch-check` 量全部不重复 OID 的大小。
3. 三个都不超过 8 MB 的读三个，否则只读 SVN 那个（与 `supersede_ok` 相同）；累计超过上限后不再预读。一次 `git cat-file --batch` 读完进缓存。
4. `supersede_ok` 先查缓存，没有的照旧单个读。空 blob 每次 `supersede_plan` 只算一次。

- `--batch` 输出 `<oid> <type> <size>\n<内容>\n`，不存在时 `<oid> missing\n`：不进缓存，交给单个读的路径照原样报错。
- 缓存漏读只会变慢、不会算错；正确性全在 `--batch` 解析上，解析单测覆盖 missing、0 字节、以 LF 结尾的内容、带 NUL 的二进制。
- `--batch` 与 `cat-file blob` 在 replace ref 下读到的内容是否相同，**在 fixture 里实测**，再补等价测试（AGENTS.md §6.2）。
- 读二进制要一个返回字节的 stdin 版本（`git_cli.rs` 的 `run_git_stdin` 返回 `String`），不引入依赖。

备选：B 常驻 `cat-file --batch-command` 会话（要补按长度读与出错退回的状态，收益与 A 相同，不做）；C libgit2（`svn_follow_disk.rs:424` 的理由，否决）。

### 3.3 报告与冲突框带提交说明

- `FollowReport` 加 `#[serde(default)] commit_subjects: BTreeMap<String, String>`（JSON `commitSubjects`），只为 `dropped` / `rewritten` / `snapshot` / `not_rewritten` / `disk_resolved` 里出现的 OID 填 `%s`，取自重放用的 `ReplayCommit.subject`，不多起进程。旧 journal 靠 `serde(default)` 兼容。
- 冲突结局（`跟进遇到冲突` 框与 `staleDisk` 之外的冲突提示）里的 `at` 只有 hash，`FollowReport` 管不到：结局同样带上说明（字段名实现时按现有结构定，记进决策日志）。
- 前端：丢弃行 `text` 是说明、`meta` 是 10 位 hash；`commitLabel` 带说明；没有说明时与现在相同。

## 4. 任务

| Task | 内容 | 验证 |
|---|---|---|
| 0 | worktree、本计划与决策日志 | — |
| 1 | ①：先写失败测试（只含被忽略文件的目录等价；混入 unversioned、确认出错、路径含空格中文与 `@`、目录自身改属性），再实现，补性能字段 | `cargo test --test svn_recheck_wcdb` |
| 2 | ②：先写预算测试（supersede 阶段 `cat-file` ≤ 2、`hash-object` ≤ 1），`--batch` 解析单测，replace ref 实测；现有 F2 ① 行为测试原样通过 | 相关测试二进制 |
| 3 | 提交说明：Rust（丢弃、「已全部提交」捷径、冲突结局、旧 journal 读回），Vitest，`follow-report-long` 布局场景换长说明 | `pnpm test`、`pnpm test:layout` |
| 4 | 全量验证与独立 review | 前端 `pnpm build` / `pnpm test` / `pnpm test:layout`；Rust `cargo fmt --check` / `cargo clippy --all-targets` / `cargo test`（分批） |

## 5. 不做的

| 项 | 能省 | 为什么不做 |
|---|---|---|
| ④ 阶段边界查 wc.db 戳，有变化提前重来 | ① 之后约 0.3 s | 重来必须等提交做完，提前发现省不出时间 |
| C' 改动全被换回时直接判丢 | 每个约 0.33 s | 用户这轮没选 |
| 体检对纯 `svn add` 本地回答 | 每次 0.6–4.6 s | 用户这轮没选；正确性要单独设计 |

## 6. 验收（装到本机之后）

- perf 日志 `wc.db node status` 为 `ok: true`，带 `confirmedDirs`；jkk.log 不再出现「发布前复核读不了 wc.db」。
- 自己交的文件与本地提交重叠的那次跟进，supersede 阶段 `git cat-file` ≤ 2 个。
- 跟进完成框「丢弃的 commit」每行看得出是哪个提交；冲突框写出是哪个提交。
