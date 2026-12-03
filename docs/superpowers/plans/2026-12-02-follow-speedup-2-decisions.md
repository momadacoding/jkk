# 跟进提速第二轮：决策日志

计划：[`2026-12-02-follow-speedup-2.md`](2026-12-02-follow-speedup-2.md)。分支 `worktree-follow-speedup-2`，基点 `dffc5ce`。

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 0 准备 | 完成 | 本文件、计划 | — |
| 1 ① 复核走 wc.db | 完成 | `svn_wcdb.rs`（`node_statuses_confirming`、`confirmedDirs`）、`svn_nodes.rs`（`only_ignored_below`）、`svn_follow.rs`（`still_valid` 改调）、`tests/svn_recheck_wcdb.rs`（+7 个场景） | 桩下 5 个等价测试失败；实现后 `cargo test --test svn_recheck_wcdb` 26 过 1 忽略 |
| 2 ② supersede 批量读 blob | 完成 | `svn_follow_disk.rs`（`SupersedeEntries`、`Pre`/`pre_check`、`SupersedeBlobs`、`parse_batch`）、`git_cli.rs`（`run_git_stdin_bytes`）、`svn_follow.rs`（`supersede_plan`）、`tests/svn_follow_supersede_budget.rs`、`tests/svn_supersede_blobs.rs` | 预算测试改前 `cat-file` 40、`hash-object` 3（失败），改后 2 / 2；`svn_supersede_blobs` 4 过；`svn_follow` 144、`svn_follow_hooks` 40、`svn_follow_snapshot` 12、两个旧预算测试全过；clippy 无告警 |
| 3 提交说明 | 完成 | `svn_follow.rs`（`commit_subjects`、`note_subjects`、`manual_subjects`）、`src/engine/svnFollow.ts`、`tests/vitest/svnFollow.test.ts`、`tests/layout/harness.tsx`、`tests/svn_backend.rs`、`tests/svn_follow.rs` | `svn_follow` 144、`svn_backend` 36、`pnpm build`、`pnpm test` 2227、`pnpm test:layout` 230 全过；harness 截图核对 |
| 4 验证与 review | 完成 | 提交 `146fbf9`；review 修复另一提交，新增 `tests/svn_recheck_wcdb_follow.rs` | `cargo fmt --check`、`cargo clippy --all-targets` 无告警；`cargo test --lib` 251 过；129 个集成测试二进制分 5 批全部 ok；`pnpm build`、`pnpm test` 2227、`pnpm test:layout` 230 全过。独立 review：无阻断，8 条全部处理；修复后 `svn_recheck_wcdb` 26、`svn_recheck_wcdb_follow` 1、`svn_supersede_blobs` 5、`svn_follow_supersede_budget` 1、`svn_follow` 144、`svn_follow_hooks` 40、`svn_follow_snapshot` 12、`pnpm test` 2227、`pnpm test:layout` 230 全过 |

## 决策条目

### Task 0

- **偏离使用报告**：报告建议的计划在开工前补了 5 处（2026-12-02 对话里核对报告时发现）：
  1. 报告的目标写「每个出现 commit 的地方带说明」，但冲突框的 `o.at` 属于冲突结局、不在 `FollowReport` 里。计划把冲突结局纳入 Task 3。
  2. ① 的确认命令补了传参规则：仓库相对路径（本机 svn.exe 不收中文绝对路径）、`peg_safe`、用 `parse_status_entries` 的归一化路径比较。
  3. ① 的「确认 ≈0.1 s」未实测（同一日志 `svn info` 0.47 s），验收按实测。
  4. ② 「仍只走 git 命令」不足以证明 `--batch` 与 `cat-file blob` 在 replace ref 下读到相同内容，改为 fixture 实测 + 等价测试。
  5. ② 预读的过滤条件与 `supersede_safe` 共用一个函数，不复制。
- **报告的错误**：2.4 节说提交说明「从同一条 `git log` 读出」。实际主路径是 libgit2（`svn_replay.rs:138`），`git log` 是退路；`svn_local_only_edit.rs:169` 取正文第一行。首段多行时与 `%s` 不同，只影响显示。
- **报告的错误**：报告 4.1 说 `svn rm --keep-local` 留下的文件是 `?`。现有测试 `not_present_excluded_obstructed_and_kept_local_read_the_same` 实测它是 `deleted`（受控节点）；会被列成 `?` 的是只剩未版本控制文件的情形。结论（照旧退回）不变。
- **确认函数的位置**：报告让 svn 调用写在 `still_valid` 的闭包里。测试要用同一个真实确认函数，所以实现放 `svn_nodes::only_ignored_below`，`still_valid` 的闭包只转调它；`svn_wcdb` 依旧不起进程。

### Task 1

- **计划没写的坑（实测，2026-12-02，svn 1.14.5，本机 ACP 1252）**：svn.exe 按系统 ACP 转换命令行参数，**相对路径里的中文同样变成 `?`**（`svn status -- "D/音 频 @x@"` 报 E155010，路径显示成 `D\? ? @x`）。计划 §3.1 原写「传仓库相对路径」不够。
  - 在目录里面跑、不带 target 照常可用：输出里目录自身是 `.`，子项是相对名字。
  - 纯 ASCII 目录从仓库根带 `@` 一次传：输出路径是 `E@y\x.tmp`，**不带** peg 的 `@`，归一后与目录前缀直接比。
  - `--depth immediates --no-ignore` 对被忽略的子目录只列一条 `I`，不往下列；全量 `status -v --no-ignore` 也不往下列，两边一致。
  - 目录自身只改属性时在输出里有一条（`props="modified"`），按「目录自身」跳过。
- **偏离计划**：含非 ASCII 字符的目录逐个在目录里跑（每个一个 svn 进程），超过 `MAX_CONFIRM_ONE_BY_ONE = 8` 个时报错、退回全量 `svn status`。8 是按「全量 status 约 1.1–1.3 s、一个 svn 进程 0.1–0.15 s」估的，未在现场实测。ACP 936 的机器上中文相对路径大概能直接传，但没有实测，不按机器区分。
- **偏离计划**：`node_statuses` 不是「传一个永远答否的确认函数」，而是不传（`None`）：保留在第一个目录上立刻退回、日志原文逐字不变。确认路径下收齐所有目录后只问一次。
- **为什么安全**：确认只把「svn 也会丢掉的条目」放行。svn 路径 `read_node_status` 丢掉 `item="ignored"`（`svn_nodes.rs:66`），所以只含被忽略条目的受控目录在两条路上都没有子项、`dir_revs` 都不把它当目录。任何非 `ignored` 的子项（`?`、`~`、external）都答「不是」；命令出错、XML 读不懂也退回。等价性由 `assert_equivalent_by` 在 5 种形态上钉住（只含被忽略文件 + 被忽略子目录、目录自身改属性、继承的 `svn:global-ignores`、中文 / 空格 / `@` 目录名、8 个非 ASCII 目录）。
- **测试覆盖**：退回的 3 种（混入未版本控制文件、只有未版本控制文件、确认出错且日志带原因）；第一个等价测试先断言不确认时退回，证明测的是现场那一类，并断言只问一次、只问那一个目录。

### Task 2

- **计划没写的坑（实测，2026-12-02，git 2.51.2；Client 机器是 2.55，未在那边测）**：
  - `cat-file --batch` 与 `cat-file blob`、`--batch-check=%(objectsize)` 一样认 replace ref，三者读到的都是替换后的内容；`--batch` 头一行写的是**请求的**名字，不是替换对象的。实现按请求顺序配对，不认头一行的名字。
  - 不存在的对象输出 `<名字> missing`。
  - 空 blob 不是虚拟对象：没写进对象库时 `cat-file blob e69de29…` 报 `bad file`，`merge-file --object-id` 同样读不到，所以仍要 `hash-object -w`。
- **偏离计划**：`hash-object` 的预算写成 ≤ 2，不是计划的 ≤ 1。整次跟进另有一个核对磁盘内容的 `hash-object --stdin-paths`（固定一次）；改动前是 3（空 blob 每个带新文件的提交一次 + 那一个）。
- **偏离计划**：`supersede_safe` 改成接收读好的 `SupersedeEntries`、不再返回 `Result`。树条目在 `supersede_plan` 里每个 commit 读一次，预读与核对共用，没有多读；读不了条目的 commit 照原来的退路（`touched_paths` 记进 `refused`），日志原文不变。
- **偏离计划**：预读超过上限时跳过这一组、继续看后面更小的组（计划写「累计超过后不再预读」）。只影响哪些 blob 进缓存，不影响结论。
- **为什么安全**：
  - 缓存只回答「大小」和「内容」，核对规则一行没改。没进缓存的（预读出错、对象不存在、超上限、大小与内容长度对不上）照旧单个读、照原样报错。
  - 「过滤哪些路径要核对」只有一份（`pre_check`），预读与核对共用，不会读错 blob。
  - 等价测试 `preloaded_and_one_by_one_reach_the_same_verdicts` 在同一个提交里放了 9 种形态（能换、只交了一部分、9 MB 文本、9 MB 二进制、UTF-16、新文件、replace ref、两边相同、对象不存在），预读与不预读的结论逐条相同，`blocked` 为空和非空各比一次；并先断言 5 个换、4 个不换，证明不是在两份「全换」之间比。`a_small_preload_limit_reaches_the_same_verdicts` 用 0 / 10 / 1024 字节的上限再比一遍。
  - `parse_batch` 格式不对就整个报错、丢掉整份预读：单测覆盖 0 字节、内容以 LF 结尾、带 NUL、`missing`、非 blob，以及 5 种坏输出。

### Task 3

- **偏离计划**：冲突结局（`FollowOutcome::NeedsManual`）同样加了 `commit_subjects`，覆盖 `at`、`details[].commit`、`snapshot` 里的 commit；前端冲突提示的两句（`describeFollowOutcome`、`describeFollowConflictModel` 的 intro）写成 `把提交 0a90131279「说明」 重放…`。冲突框里按路径列的快照清单（`路径（hash）`）**没加**说明：同一个说明会在每一行重复一遍，反而难读。
- **偏离计划**：后端说明为空的 commit 不进 `commit_subjects`；前端也把只有空白的说明当成没有。
- **偏离计划**：「已全部提交」捷径不用单独接：它的结果同样走 `Replayed::Moved` 的 `dropped`，`note_subjects` 一并覆盖。由 `follow_after_external_no_ff_merge_uses_all_committed_shortcut` 断言（merge commit 与 topic commit 两条说明）。
- **计划没写的坑**：句子模板里 hash 后面本来有一个空格（`把提交 X 重放`），带说明后是 `「说明」 重放`。保留这个空格：去掉的话没有说明时就成了 `0a90131279重放`。
- **为什么安全**：只是报告与冲突结局里多一个字段，不是命令签名改动，不新增 invoke。`FollowReport` 的字段带 `serde(default)`，旧 journal 读回由 `a_follow_report_from_before_commit_subjects_reads_back` 钉住；`NeedsManual` 只序列化、不进 journal。说明取自重放用的同一份 `ReplayCommit`，不多起进程。
- **视觉核对**：Vite dev server + Playwright 打开的有头 Chromium（1100×800，DPR 1）看 `follow-report-long`：「丢弃的 commit」每行的长说明自动换行，hash 灰色靠右；分组名 `commit ffffffffff「…」` 一行放得下。用的是 harness，**没在 Tauri 真实窗口里看**。
- **待用户看实物再定**：说明在前、hash 在后的排法；说明沿用路径那一列的等宽字体。

### Task 4（独立 review，opus 子代理，2026-12-03）

review 无阻断项，8 条全部处理：

| 第几条 | 级别 | 问题 | 处理 |
|---|---|---|---|
| 1 | 应修 | 预读等价测试在缓存为空时也会绿，边缘形态从没证明是从缓存读的 | 加 `SupersedeBlobs::cached`（`doc(hidden)`），新测试 `the_preload_really_serves_each_shape_from_the_cache` 逐个核对 replace ref、9 MB 文本只读 SVN 那份、9 MB 二进制、UTF-16 三份、空 blob、不存在的对象不进缓存 |
| 2 | 应修 | 冲突框的布局场景没有长说明 | `follow-conflict-long` 加 `commitSubjects`，`pnpm test:layout` 230 过 |
| 3 | 小 | 超过 8 个非 ASCII 目录时日志说「svn 确认这些条目不全是被忽略的」，与事实不符 | `only_ignored_below` 改为报错，日志写真实原因，退回类别不变；测试断言原因文字 |
| 4 | 小 | 「一次问完」的断言对空列表也成立 | 改成 `assert_eq!(asked, [["Code/Empty"]])` |
| 5 | 小 | 没有端到端证明跟进的复核不再退回 | 新测试二进制 `svn_recheck_wcdb_follow.rs`：真实自动跟进，性能记录里每条 `wc.db node status` 都是 `ok: true`、`confirmedDirs ≥ 1` |
| 6 | 小 | 空 blob 直接塞进缓存，不经 `cat-file`，有 replace ref 时与原来不同 | **偏离 review 建议**：没有只记日志，而是预读时先 `hash-object -w` 再与别的 blob 一起经 `cat-file --batch` 读；`empty_blob()` 不再往缓存里塞东西。进程数不变（`hash-object` 仍一次） |
| 7 | 小 | 预算测试的模块文档还写着 `hash-object` 不超过 1 个 | 改成不超过 2 个，并写明各是哪个 |
| 8 | 小 | 同一组里重复的 OID 被算两次字节数；全被挡住时也预读 | 第一点改为先去重再算；第二点只多两个进程、不影响结论，保留 |

### 合并 master 与第二次 review（`/code-review medium`，2026-12-03）

- 合进 master 的 PR 233（与本 PR 同改 `tests/svn_follow.rs`、`svnFollow.ts`、`svnFollow.test.ts`，无文本冲突）后重跑：`pnpm build`、`pnpm test` 2237、clippy、`--lib` 251、`svn_follow` 155、`svn_backend` 36 及本 PR 的 4 个测试二进制全过。
- 第二次 review 5 条，都是小问题：

| 第几条 | 问题 | 处理 |
|---|---|---|
| 1 | 「丢弃的 commit」里的提交说明用的是路径的等宽字体 | 改：`ReportItem` 加 `prose`，有说明的条目标上，`li.prose .follow-path` 用正文字体（同 `li.more` 的写法）。Task 3 「待用户看实物再定」的字体一项就此定下；`pnpm test:layout` 230 过 |
| 2 | 确认路径下，前面已有要确认的目录、后面读不了目录时，退回类别写成「读不了目录」 | 不改：前面那些目录还没确认，不能说它们就是原因；读不了目录才是这次停下的真实原因。不确认的路径（`node_statuses`）仍在第一个目录上立刻退回，类别不变 |
| 3 | 确认命令没带 `--ignore-externals`，目录下有 external 时答「不是」 | 不改：有意保守（见 Task 1「为什么安全」）。wc.db 里 external 本身是 `merged` 的一项，挂了 external 的目录有子项、不会进确认清单；若 svn 在确认里列出 wc.db 没有的 external，说明两边对不上，退回才对 |
| 4 | 非线性 commit 之后的 commit 路径全被挡住，仍读条目、预读 blob | 不改：树条目改动前就逐个读；预读有 64 MiB 上限、只多一次读；而且重放要求线性，这种链本来就重放不了 |
| 5 | 中文目录的工作目录拼成 `C:\repo\Code/音 频`，混用分隔符 | 不改：`directories_named_with_spaces_chinese_and_at_signs_read_the_same` 用的正是 `Code/音 频 @x`，在 Windows 上确认通过（`assert_equivalent_by`），混用分隔符实测可用 |
