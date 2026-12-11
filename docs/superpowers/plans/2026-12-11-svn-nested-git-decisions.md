# 白名单里的嵌套 git 仓库（PR1：修法 A′ + B）实现日志

设计见 `docs/superpowers/specs/2026-12-11-svn-nested-git-design.md`。

## 进度总账

| Task | 内容 | 状态 | 产出 | 验证 |
|---|---|---|---|---|
| 1 | spec 与本日志 | 完成 | 两份文档 | — |
| 2 | 失败测试：建库 / 跟进 / 预检 / 重建 / 体检 | 完成 | `src-tauri/tests/svn_nested_git.rs` | 改代码前 7 条全部失败，跟进那条复现了现场原话「一个是文件、一个是目录」 |
| 3 | `NestedGit`：从脏清单认出两类目录 | 完成 | `src-tauri/src/engine/svn_nested.rs` | 单元测试 4 条通过 |
| 4 | `TempIndex` 排除 + 占位条目；接入录制、预检、体检 | 完成 | `svn_baseline.rs`、`svn_init.rs`、`svn_include_check.rs`、`svn_sync_check.rs`、`svn_check_index.rs` | `svn_nested_git` 8 条通过 |
| 5 | `displaced_entry` 提示点名嵌套仓库 | 完成 | `svn_baseline.rs` | `tests/svn_baseline.rs` 新增 1 条通过 |
| 6 | 交付的 `git_dirty` 不算未跟踪的嵌套仓库（计划外） | 完成 | `svn_sync_out_check.rs` | 交付预检用例通过，含「嵌套仓库里真没提交的改动照样挡住」 |
| 7 | 全量验证与 review | 完成 | | 见下 |

验证（最终代码上）：`cargo fmt --check`、`cargo clippy --all-targets` 无告警；`cargo test` 按测试二进制分批跑完全部
`tests/*.rs`（svn 相关 80 个、其余 54 个）与 `--lib`，全部通过。没有前端改动，`pnpm build` / `pnpm test` 未跑。

## 决策条目

### Task 1

- **偏离计划**：现场报告建议 B 从 `svn/base` 取条目、建库时从磁盘取。改成一律放一条磁盘上不存在的占位条目：
  所有入口同一条路，不依赖基线里有没有这个目录。实测 `git add -A` 遍历完后会把它当删除摘掉。
- **计划的错误**：现场报告说「jkk 只在建库时写一次 exclude」。实际「纳入更多扩展名」也会重写
  （`svn_extend.rs` 调 `write_exclude`），文件头是我们的就不备份，手加的规则会被覆盖。
- **计划没写的坑**：`--pathspec-from-file` 不能与命令行上的 pathspec 并用，白名单的 pathspec 要一起走 stdin。
- **计划没写的坑**：SVN 管的目录里的 `.git` 在 `svn status --no-ignore` 里列成 `?`（svn 1.14 实测），
  所以认 SVN 管的嵌套仓库不用另外遍历磁盘。

### Task 2

- **计划没写的坑**：「从空索引起步」的跟进回退很难单独在 fixture 里触发（要旧基线里有现在已不算 W 的文件）。
  现场原样的链条用 `the_field_chain_…` 复现：两个 worktree 让从旧基线录的核对失败，回退到空索引后撞上
  嵌套仓库里一个要换回服务器内容的文件。另用重建基线（同一个录制函数、从空索引起步）单独覆盖。

### Task 4

- **计划没写的坑**：排除一个被 `.gitignore` 忽略的目录时，`git add` 报 `The following paths are ignored…`
  并以 1 退出（git 2.51 实测，命令行与 `--pathspec-from-file` 相同）。`tests/svn_sync_check.rs` 里编译产物
  `obj/` 的两条用例因此失败。改成先用一次 `check-ignore` 问 git，被忽略的目录不排除：git 本来就不进去，结果不变。
- **计划没写的坑**：`update-index --index-info` 不要求对象存在（实测），占位条目的空 blob 只算 OID、不写对象，
  预检「一个对象都不写」的约束（`tests/svn_exclude.rs`）不受影响。
- **为什么这么改是安全的**：
  - A′ 排除的只有 SVN 报 `?` / `I` 的目录，里面每个文件原本就被 `classify` 判成 `Drop`、录完从候选索引摘掉；
    排除后它们从一开始就不进索引，基线树不变。纳入集合核对的期望集合同样剔掉了它们，两边仍然一致。
  - B 的占位条目在磁盘上不存在，`git add -A` 把它当删除摘掉；之后再无条件 `--force-remove` 一次，
    基线树里不可能出现它。占位名在磁盘上存在时换后缀，保证上面的前提成立。
  - 没有嵌套仓库时 `add_all_nested` 走原来的命令，逐字相同；只读预检照旧不写对象。
  - 只动临时索引，不碰真实索引、HEAD、工作区。

### Task 6

- **偏离计划**：现场报告的修法里没有这一条。`git_dirty`（交付前检查与交付途中的核对）用
  `--untracked-files=all`，SVN 不管的 worktree 出现为 `?? X/`，被当成「还没提交的改动」，交付永远过不去。
  现场被手加的 exclude 规则挡住了，删掉那两行就会出现。
- **为什么这么改是安全的**：`--untracked-files=all` 下只有嵌套仓库以带尾斜杠的目录出现。它们在 git 里提交不了，
  交付也不碰它们；受 SVN 管的嵌套仓库在 git 里有条目，里面的改动照常按文件列出（用例断言过）。

### Task 7

- **偏离计划**：`tests/svn_init.rs` 里三条用例原来用「SVN 不管、没有提交的嵌套仓库」制造预检失败，本 PR 之后它不再失败。
  改用仍会失败的形态：嵌套仓库的 `.git` 本身被提交进了 SVN（`svn status` 不报它，两类都认不出）。三条用例要验证的
  （预检在 `git add` 前拦下、失败后改名的 `.gitignore` 还原、错误里带各阶段耗时）不变。
- **遗留**：`.git` 被提交进 SVN 的仓库仍被预检拦下，本 PR 不处理。UI 里对真实索引的「全部暂存」会不会把 SVN 不管的
  嵌套仓库记成子模块指针，本 PR 没查。

### Task 8：独立 review 之后

独立 review（opus subagent）结论：没有阻断问题，1 条建议修、6 条 nit。处理如下：

- **计划的错误（本 PR 自己的论证漏洞，已修）**：Task 4 的等价论证漏了「已在起步索引里、磁盘上已删除」的条目。从旧基线
  起步时，服务器删掉、本地因留着未版本控制文件而变成 `?` 的目录，其旧条目被 `:(exclude)` 挡在 `add -A` 之外、留在
  索引里，纳入集合核对失败、退回空索引全量重录（结果仍正确，但多花一次全量哈希）。现在排除之前先把落在这些目录里的
  现有条目摘掉：它们在服务器 rN 上都不存在，与不排除时 `add -A` 的结果相同。
  `entries_already_in_the_index_under_an_unmanaged_directory_are_dropped` 钉住它（去掉修复时失败，已实测）；端到端的
  `a_directory_deleted_on_the_server_but_kept_locally_is_followed_from_the_old_base` 去掉修复也能过（走回退），只证明结果正确。
- 体检用例加了第三遍直接调 `record_disk_tree`，断言 `reused == true` 且录出的树等于基线树。
- 现场形态那条跟进用例改名，不再声称走了空索引回退（修复后从旧基线一次录成）。
- 占位条目的空 blob 改用不带 `--path` 的 `hash-object --stdin`，不跑 clean 过滤器。
- spec 的占位从 `Tools/Nested`、`.py` 统一成与测试相同的 `Code/Nested`、`N.cs`，不保留现场的目录结构（AGENTS.md §11.1）。
- **遗留（不在本 PR 处理）**：
  - 嵌套仓库在白名单根的**祖先**上（白名单是 `Code/Sub`、`Code/.git` 存在）：只对白名单根跑的 `svn status` 列不出它，
    `git add` 静默收 0 个文件，由纳入集合核对报缺文件，但不点原因。改动前就是这样。
  - `git_dirty` 现在放过用户新建、还没进基线的嵌套仓库。它们本来就提交不进 git，交付也带不上；原来的「未提交改动」提示
    同样不对。是否在交付结果里提示一句，留到有现场需要时再定。
