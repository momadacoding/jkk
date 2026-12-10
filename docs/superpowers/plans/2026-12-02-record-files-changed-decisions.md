# 2026-12-02-record-files-changed 实现日志

计划：[2026-12-02-record-files-changed.md](2026-12-02-record-files-changed.md)。

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 0 准备 | 完成 | 本文件、计划 | worktree `worktree-record-files-changed`，基点 `4dd846c`（本地 master；fetch 时沙箱没有网络，未能核对远端） |
| 1 后端 | 完成 | `src-tauri/src/engine/svn_init.rs`、`svn_baseline.rs`（`TempIndex::blob_oids` / `hash_disk`）、`tests/svn_follow.rs` 8 个新用例 | 新用例先对桩跑出 7 个失败（两条集成用例报的正是 `svn_baseline_lying`），实现后 9 个相关用例全过（含原有的 `a_stale_scan_cache_cannot_record_a_lying_baseline`） |
| 2 前端 | 完成 | `src/engine/svnFollow.ts`、`src/components/svnSyncFlow.ts`、`RepoTab.tsx`、`tests/vitest/svnFollow.test.ts` 5 个、`svnSyncFlow.test.ts` 5 个新用例 | 两个测试文件 277 个用例全过 |
| 3 验证与 review | 完成 | 独立 review（opus 子 agent）：无高危；中-1、低-1、低-2、低-4 已修，低-3 接受。修完新增 Rust 用例 3 个 | 修完重跑：`pnpm build` 过；`pnpm test` 120 个文件 2222 个用例全过；`cargo fmt --check`、`cargo clippy --all-targets` 无告警；`cargo test` 分三批跑完 129 个测试二进制全过，`--doc` 过 |

## Task 1 后端

### 计划的错误

- **`svn status` 不收 `--targets`。** 原方案写「目标写进 `--targets` 文件（同 `TempFile::for_svn_arg`）」。实测 SVN 1.14.5：`Subcommand 'status' doesn't accept option '--targets ARG'`。

### 计划没写的坑

- **中文路径不能放在 svn 命令行上。** 开发机系统代码页 1252：`svn status --xml -- "目录 a/中文 文件.txt"` 报 `W155010: The node '...\?? a\?? ??.txt' was not found`，退出码却是 0，输出里一条 entry 都没有。如果照着逐文件把路径传给 svn，中文文件会被静默当成「SVN 说干净」。

### 偏离计划

- **「SVN 说有本地修改」改成对单元根跑 status。** 对被拦文件所在的单元根（`WcIdentity::wc_root`，体检的 `svn diff`、本地 floor 的 status 都把它放在命令行上）跑 `svn status --xml --ignore-externals`（不带 `-v`，只列有改动的），再从结果里挑出被拦的文件。代价是遍历整个单元，只在被拦下时跑。
- **先比内容，比不出来才跑 status。** 被拦文件全都能用「磁盘没了 / 内容与录入不同」解释时不跑 status。18:51 那次就是这种：改动发生在 `git add` 之后。
- **核对失败时整次报 `svn_baseline_lying`。** 计划没写核对本身出错（进程失败、文件读不了）时怎么办。按「混着真问题时宁可停下」的原则，退回原来的码，`jkk.log` 记一条 warn。
- **单独录制模式的体检失败不再标在「基线体检」阶段。** 原来 Lying 在 `clock.run("基线体检（svn diff）")` 里面就转成错误；现在体检阶段返回 Lying 清单，转错误放在随后的「核对被拦下的文件」阶段里，初始化的耗时表把失败标在这一阶段。没有测试依赖原来的标法。
- **用例的位置与名字。** 计划写的「核对函数直接测」五条合成了六个用例：「SVN 说有修改」单独一个（`a_file_svn_now_calls_modified_counts_as_changed`，status 之后、`git add` 之前被改），「不在候选索引里」与「内容相同、SVN 也说干净」合成一个。中文路径用例两条路各放一个文件，确认 status 输出里的中文路径对得上。
- **内容比对不用 `hash-object --stdin-paths`。** 计划写的是它。第一版照做（`TempIndex::hash_disk`，带候选索引的 `GIT_INDEX_FILE`，以为这样能对齐 `git add` 的行尾规则），独立 review 指出两处问题，已改掉，见下面「独立 review」。现在是 Rust 里读出字节，先比原样字节的 blob（git2 进程内算），对不上再用 `hash_blob_dry`（`hash-object --path --stdin`，与 `git add` 同一套过滤）算刚读出的那份字节（`svn_init::same_as_recorded`）。`hash_disk` 已删除。

### 独立 review（2026-12-02，opus 子 agent，按 §13）

结论：无高危。

| 条目 | 处理 |
|---|---|
| 中-1：带 `GIT_INDEX_FILE` 并不能让 `hash-object` 走「索引里已有 CRLF 就不归一」的规则（review 实测 git 2.51.2）。录入的 blob 带 CRLF、`autocrlf` 开着时，没动过的文件会被判成「内容不同」，一次真 Lying 可能被误报成新码 | 已修：先比原样字节的 blob。新增 `an_unchanged_file_whose_recorded_blob_kept_crlf_does_not_count_as_changed` |
| 低-1：代码生成工具独占着文件时 `hash-object` 整批失败，核对退回成「基线体检没通过」，正是要修的场景 | 已修：读不了的单个文件算被改了，不让整次核对失败。新增 `a_file_held_open_exclusively_counts_as_changed_instead_of_failing_the_check`（Windows，`share_mode(0)`） |
| 低-2：第 3 次之后横幅是「不用处理：……点「跟进」」，自相矛盾；初始化、重建也报这个码，那里没有自动重试 | 已修：后端文案不再以「不用处理」开头，改说「不是基线出了问题」；前端只在还会自动再试时加「不用处理：」 |
| 低-3：定时器与 wc.db 触发的重试叠加时，最多多出 1 次尝试 | 接受：计数封住了新定时器，不会循环；多一次就是多一遍录制，约 7 秒 |
| 低-4：缺「核对本身失败 → 退回 lying」与 autocrlf 的用例 | 已补：`a_check_that_cannot_finish_keeps_the_refusal_as_a_lying_baseline`、上面的 CRLF 用例 |

### 计划没写的坑（续）

- **混合仓库平时 autocrlf 不起作用。** `.git/info/attributes` 固定有 `* -text`（`svn_attributes::EOL_RULE`）。CRLF 用例第一次写的时候没去掉这条规则，修之前就通过了，测的不是 review 说的形态。去掉规则后用例在修之前失败、修之后通过。规则缺失的仓库是真实存在的：被删掉，或者是老版本建的库（`has_eol_rule` 会在重建时补回）。
- **「核对失败」用例第一版测不出那条路。** 被拦的是一个干净文件，核对就算做成了也会报 lying。改成只有 SVN 那条路认得出的文件，并先断言核对做成时会换码。
- **TDD 的顺序（review 修复）。** CRLF 用例确认过修之前失败。独占用例没有单独对修之前的代码跑；按旧代码的路径（`hash-object` 整批报错 → `changed_of` 里 `unwrap` panic）它一定失败。

### 为什么这么改是安全的

- 只改「被拦下之后报什么码」。体检判据、拦不拦、动不动 ref 都没变：两种码都是 `Err`，一个 ref 都不动（集成用例断言了 `svn/base`、`HEAD` 不动、没有残留）。
- 换码要求**全部**被拦文件都能用「录制期间被改了」解释；核对本身出错退回原码。最坏情况是一次真问题被误认成「文件在变」：前端最多再自动试 2 次（每次一遍录制，约 7 秒），之后停下等人，横幅写着要点「跟进」。体检照样每次都拦，不会录出撒谎的基线。
- 核对只读：`ls-files --stage`（libgit2）、读文件、`hash-object` 不带 `-w`、`svn status`。不写对象库、不改索引、不碰工作副本。
- 跟进模式下核对放在写树线程 `join` 之后，不与写树争候选索引文件。

## Task 2 前端

### 偏离计划

- **「5 秒后自动再试。」接在后端文案第一行末尾，不是整段末尾。** 后端文案第二行起是文件清单（最多 20 行），接在清单之后不容易看见。没有清单的文案照旧接在末尾。
- **`autoFollow` 的返回值从 `boolean` 改成 `'done' | 'retry' | null`。** 计划写「在 `.then` 里 `wait` 之后 `nudge`」，`.then` 要知道这次是不是该定时，原来的布尔值表达不了。只在本文件内部用。
- **TDD 的顺序。** 前端用例在实现之前写好，但没有先单独跑一遍看它失败（引用的导出那时还不存在，必然失败）。

### 计划没写的坑

- **第 3 次之后现场仍放掉，判定什么时候会重新写回。** 核对了 `repoStore.ts`：文件事件与切回窗口走 `requestSvnCheck(path, false)`，wc.db 戳没变就不跑第二档，`svnSync` 不会被重新写回；代码生成一直写文件也不会触发重试。会触发的是 wc.db 变化（撤销、更新、提交）、HEAD 变化、切换标签（effect 的 `active` 依赖），与 `svn_preflight_conflicted` 现有的行为相同，没有新增触发源。

### 为什么这么改是安全的

- 定时等待在 `exclusive` 外面，不占 `running`：等的时候「跟进」按钮照样点得动（用例覆盖）。等完只是 `nudgeAutoFollow`，由 effect 按当时的现场决定试不试：现场变了、或者已经有人点了「跟进」，那次叫醒就是空转。
- 计数按现场键，键变了从 1 起；同一现场封顶 3 次定时。
