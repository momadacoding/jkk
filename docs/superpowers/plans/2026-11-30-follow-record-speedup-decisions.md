# 跟进录基线提速 · 实现日志

计划：[`2026-11-30-follow-record-speedup.md`](2026-11-30-follow-record-speedup.md)

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 1.0 worktree、计划、本日志 | 完成 | 本文件、计划 | 基点 `3446ac0`（master），`git status` 干净 |
| 1.1 补打点 | 完成 | `svn_include_check.rs`、`svn_preflight.rs`、`tests/svn_follow_scan_budget.rs` | 改前失败、改后通过 |
| 1.2 A 遍历提速 | 完成（含 review 第 1、2 条的修复） | `svn_include_check.rs` | lib 对照测试 4 条；`svn_exclude` 等走遍历的测试二进制 |
| 1.3 B 预跑并行 | 完成 | `svn_cli.rs`、`svn_health.rs`、`tests/svn_cli.rs` | lib `lanes_tests` 3 条；`svn_cli` 30 条；scan_budget 重叠断言 |
| 1.4 PR-1 验证、review、Draft PR | 完成 | 本日志 | fmt、clippy 干净；全量 123 个测试二进制 + lib 全过（review 修复前）；修复后 lib 233 条与走遍历 / 预跑的 11 个测试二进制全过 |
| 2.0–2.4 PR-2（C） | 待做 | | |

## 决策条目

### Task 1.0

- **偏离计划**：原分析写「代码在另一台有仓库的机器上实现」。本机就有完整仓库（mygitclient），直接在这里实现。
- **计划的错误**（2026-11-30 代码核对时改正，计划正文已是改后的版本）：
  1. 探测命令是 `svn info --xml --depth empty`（`svn_health.rs:1063`），原分析写成 `--depth 0`。
  2. 验证清单里的 `svn_include*` 测试不存在；纳入集合相关测试在 `svn_exclude`、`svn_init`、`svn_health`、`svn_sync_check`、`svn_sync_out_check`、`svn_server_set`。
  3. `:381/:398/:421–459` 是 `judge` 的行号，`judge_nodes` 在 `svn_sync.rs:210`；`judge` 还用 `node_rev` 与 `commit_rev`。
  4. 遍历的受益方漏了更新 / 交付前的纳入集合预检（`dry_run_include_set`）。
- **计划没写的坑**：C 要补四点（全无 revision 时退回、路径大小写照 `repo_relative`、没检出的目录 external 要实测、收益先实测），已写进计划 §4.3。
- **为什么安全**：只建文档，未动代码。

### Task 1.1 补打点

- 先写失败测试：`svn_follow_scan_budget.rs` 断言一次跟进里有一条「纳入集合核对：遍历磁盘」（meta `dirs`、`files`）与一条
  「preflight collect dirty」（meta `entries`），并断言探测与本地 floor status 时间上重叠（B 的验收）。改前跑：重叠断言失败
  （探测 47 ms 结束后 status 才起跑），符合预期。
- **偏离计划**：遍历的记录放在 `expected_set_folded`，所有调用方都会写（服务器核对、预检、`.gitignore` 冲突检测），不只跟进。
  名字照计划用中文；meta 另加 `reparse`（走慢路径的条目数）与 `matched`。
- **偏离计划**：前置校验只给 `read_dirty`（清点脏条目）加了记录。其余几步要么已有记录（起进程的都有 proc、`svn status parse`
  有 inproc），要么是纯内存的小计算。
- **计划没写的坑**：`perf::inproc` 不带 meta，带 meta 的记录照 `svn_sync::added_w_files` 的写法手工拼 `Record`。

### Task 1.2 A 遍历提速

- 旧实现原样搬进 `#[cfg(test)]` 当基准（`walk_reference`），新旧在两棵树上各比大小写敏感 / 不敏感、`.cs` / `*`：
  普通树（深层、中文、大小写、`.svn` / `.SVN` / `.git`、单文件条目、不存在的条目）；junction 树（仓库外、嵌套、两条指向同一目标、
  指回根成环、指回快路径进入的深层目录成环、坏掉的、能建时的目录符号链接）。
- 「Rust 对 junction 的 `is_symlink()`」改成直接断言（`a_junction_entry_reports_symlink_and_not_dir`），不靠读源码推断。
- **为什么安全**：分支条件只换了「怎么知道它是目录」，几种类型的处理与原来逐条对应（见 `walk` 的文档表）；两条路径都查祖先链
  （最初版本快路径不查，理由「普通子目录比祖先链里每一项都深」是错的，见 Task 1.4 review 第 1 条）。慢路径里 `canonicalize`
  的结果与快路径拼出的父链比较，形式一致由「指回深层目录」那条钉住。
- **计划没写的坑**：`.svn` / `.git` 的比较改成直接对 `OsStr` 做 `eq_ignore_ascii_case`，不再先 `to_string_lossy`；只比 ASCII，
  结论相同，省一次分配。

### Task 1.3 B 预跑并行

- `RunAhead` 从「一组键 + 一个线程」改成「若干道，每道一组键 + 一个线程」。`run_ahead` 变成只有一道的 `run_ahead_lanes`，
  现有调用与 `tests/svn_cli.rs` 的老用例不动。
- **偏离计划**：某一道的线程 panic 或起不来时，只丢那一道的结果，别的道照常交出去（原来一个线程 panic 就整批不用）。
  丢掉的那几条调用方照常自己跑，结论不变，只是多跑一次。
- **偏离计划**：「三道真的同时在跑」放在 `svn_cli` 的单元测试里用假命令钉（`spawn_lanes` 是私有的泛型函数，等三道都进来才放行，
  串行时 `max` 停在 1）；真 svn 的集成测试只钉「每道的结果交给参数相同的那次调用、失败原样交出去、全空不起线程」。
  另在 `svn_follow_scan_budget` 里断言探测与本地 floor status 时间上重叠：fixture 的两条命令各 30–50 ms，改前是一条接一条。
- **为什么安全**：取用按 `command_key` 逐字匹配，与跑完的先后无关；体检（`check_grouped`）发命令的顺序没变，`NotChecked`
  由它自己按顺序判，不依赖预跑的先后。三类命令都只读：探测问服务器；本地 status 只读本地 floor 的单元；floor diff 只发给其余单元。
  `fault` 注入点是 thread-local、只在主线程上命中，预跑线程不受影响（与原来的单线程相同）。

### Task 1.4 独立 review（opus subagent，只读）

| 条 | 级别 | 结论 | 处理 |
|---|---|---|---|
| 1 | 阻断 | 快路径不查环是错的：经过 junction 后祖先链不按深度单调。`J` → `a/b`、其下 `K` → `a` 时，`J/K/b` 拼出来正是链里已有的 `a/b`，旧实现截断、新实现多收一层 | 补 fixture（`Deep/J`、`Deep/a/b/K`），改前失败；快路径也查 `chain.contains`（只在内存里比） |
| 2 | 可选 | 名字以 `.` 或空格结尾的目录：短路径进不去，旧实现靠 `is_dir()` 失败当文件，新实现整次报错 | 修了：这类名字走慢路径（`win32_strips`），补 fixture，改前失败。设备名目录（`CON` 等）没处理：新版 Windows 上它们是普通名字，旧版极罕见 |
| 2 附 | — | 遍历中途子目录被删：旧实现窗口很小，现在是「列出父目录之后到进入它之前」，删了会整次失败 | 接受：失败只是这次跟进报错重来，不会录错；外部同时删目录本来就会让核对不一致 |
| 3 | 可选 | 「OneDrive 等非 name-surrogate reparse point 结果相同」没有 fixture | 文档注明「按标准库与 Windows 文档推断，没有实测」 |
| 4 | 可选 | scan_budget 的时间重叠断言在机器满载时有小概率偶发失败 | 暂不改；真正证明并行的是 `lanes_tests` 的 Condvar 单元测试。偶发失败时改成只断言 `st.ts < probe.ts + probe.dur` |
| 5 | 应修 | 进度总账没更新 | 已更新 |

- **计划的错误**：计划 §4.1 与 1.2 的「为什么安全」里「普通目录成不了环」不成立（第 1 条），计划正文已改。
