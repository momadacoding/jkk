# 跟进录基线提速：遍历、体检预跑并行、发布前复核读 wc.db

> 来源：2026-11-30 对一次自动跟进（19:56:05–19:56:39，jkk 0.10.5 release，Client 工作副本）的 perf 日志分析，
> 以及同日对该分析的代码核对。实现日志：[`2026-11-30-follow-record-speedup-decisions.md`](2026-11-30-follow-record-speedup-decisions.md)。

## 1. 结论

录新基线的 13.1 秒卡在「纳入集合核对」的一次磁盘遍历上（那次 9.4 秒，平时 4–9 秒），不是问服务器的 `svn diff`；
发布前复核那遍全量 `svn status`（2.2 秒）可以改成直接读 wc.db。

| 改法 | 内容 | PR | 风险 |
|---|---|---|---|
| A | 纳入集合核对的磁盘遍历提速 | PR-1 | 低 |
| B | 体检预跑按「道」并行 | PR-1 | 低 |
| C | 发布前复核改读 wc.db，认不出的形态退回 `svn status` | PR-2 | 中 |

A 与 B 必须一起做：只做 A，录基线会改成等后台预跑（关键路径从遍历换成预跑，省不下来）。
预计平时每次跟进省 5–6 秒，以装机后的 perf 日志为准。

## 2. 证据

### 2.1 录新基线时间线（19:56:08.0 → 21.1，共 13.1 秒）

| 时段 | 用时 | 在做什么 |
|---|---|---|
| 08.0–09.8 | 1.7 s | 从旧基线建临时索引（`git read-tree` 0.27 s）、前置校验（其中 08.38–09.34 约 1 秒没有打点）、取工作副本 URL（`svn info` 0.28 s） |
| 09.8–10.6 | 0.8 s | `git add -A` 录磁盘 |
| 10.6–11.3 | 0.7 s | 查 wc.db（被排除节点 93 ms、floor 形状 125 ms）、启动体检预跑、把本地改动换回服务器内容 |
| 11.3–20.7 | 9.4 s | 纳入集合核对：遍历白名单目录算期望集合，没有打点 |
| 后台 10.8–19.4 | 8.6 s | 体检预跑，一条接一条：探测 `svn info --xml --depth empty` 0.70 s → 21 个单元的本地 `svn status` 1.67 s → 2 个单元的 floor `svn diff` 6.23 s |
| 20.7–21.1 | 0.4 s | 写树与体检收尾并行，建基线提交 |

### 2.2 遍历是关键路径

- 11-27 起 16 次跟进，遍历段全部在 3.9–9.4 秒之间（11-30 17:55 那次 34.0 秒），每一次都比后台的 `svn diff` 结束得晚。
- 慢在写法：`svn_include_check::walk` 对每个条目调 `p.is_dir()`（再打开一次文件查属性），对每个目录调 `canonicalize`。
  Python 按同样写法遍历同一批目录 2.6–4.3 秒；只用目录项自带的类型 1.15 秒。

### 2.3 体检预跑是串行的

`svn_cli::run_ahead` 在一个后台线程里按顺序跑全部命令（`svn_cli.rs:586`），某条失败也不提前停。三类命令互不依赖：
探测与 floor diff 问服务器，本地 status 读另外的单元。

### 2.4 跟进里的三次全量 `svn status`

| 哪一次 | 用时 | 结论 |
|---|---|---|
| 准备阶段判定 | 2.1 s | 保留：录制要它给出的脏条目清单 |
| 体检本地 status | 1.7 s | 保留：必须在 `git add` 之后读；由 B 改成与服务器比对并行 |
| 发布前复核（R3c） | 2.2 s | 由 C 改读 wc.db：读到的节点只给映射计算与发布后判定用，两者都不需要「文件改没改」 |

## 3. 目标、非目标与不变量

- 目标：录基线的关键路径从「遍历」与「串行预跑」里拿掉；发布前复核不再跑全量 `svn status`。
- 非目标：准备阶段的判定扫描；体检本地 status 本身；后台服务器核对的调度；前置校验那约 1 秒（本计划只补打点）。
- **不变量 A**：期望集合与现在逐条相同，包括跟随 junction、成环时不崩。
- **不变量 B**：体检结论与失败语义不变；每条预跑命令仍起在 `git add` 之后。
- **不变量 C**：复核仍在同步锁内、读此刻的工作副本；认得出的形态里，交给 `compute_map` 与发布后判定（`judge_nodes` → `judge`）
  的输入与 `svn status` 路径一致；认不出就整次退回现在的 `svn status` 路径。

2026-11-14 决策日志否决过的几项本计划不碰：增量录制、先发布后体检、复核改看 wc.db 时间戳、`git add` 时排除脏文件、
直接读 wc.db 判断文件改没改。C 读的是 wc.db 里的节点记录本身，不看时间戳，也不判断文件内容。

## 4. 设计

### 4.1 A 遍历提速

- `walk` 改用 `DirEntry::file_type()`（Windows 上来自 `FindFirstFile` 的目录项数据，含 reparse tag，不另开文件）。
  - `file_type().is_dir()` 为真：普通目录（不是 name-surrogate reparse point）。规范路径 = 父目录的规范路径 + 目录项名字，不调 `canonicalize`；
    **仍要查祖先链**：经过 junction 之后链不按深度单调（实现时独立 review 指出，原分析写「成不了环、不必查」是错的）。
  - `file_type().is_symlink()` 为真：**name-surrogate** reparse point（junction、符号链接、卷挂载点）。原样走现在的逻辑：`p.is_dir()` 跟随、`canonicalize`、查祖先链。
  - 名字以 `.` 或空格结尾的目录也走原逻辑：Win32 短路径会去掉它们，原来靠 `is_dir()` 失败当文件。
  - 其余按文件处理，扩展名匹配不变。
- 标准库（1.99.1，`std/src/sys/fs/windows.rs` 的 `FileType::new`）：`is_symlink = 是 reparse point && tag 带 0x20000000（name surrogate）`；
  junction 的 tag `0xA0000003` 带这一位。不带这一位的 reparse point（OneDrive 占位目录、重删）走快路径：它们不改变路径解析，形不成环，
  规范路径就是自身，结果与现在相同。
- 为什么结果相同：普通子目录的规范路径就是父目录规范路径接上目录项里的真实名字，祖先链里的路径因此与现在逐个相同
  （都是 `canonicalize` 的 `\\?\` 形式起头）；两条路径都查祖先链，截断的位置也相同。
- 旧实现留作测试基准（`#[cfg(test)]`），新旧两种遍历在同一批 fixture 上比结果：指向仓库外的 junction、junction 成环（目标选经快路径进入的深层目录，不只是白名单根）、
  嵌套 junction、坏掉的 junction、能建时的目录符号链接、大小写不同的名字、中文名字、深层目录。
- 打点：`inproc` 记录「纳入集合核对：遍历磁盘」，meta 记目录数、文件数。
- 顺带受益：后台服务器核对（`svn_server_set`）、更新 / 交付前的纳入集合预检（`dry_run_include_set`）、`.gitignore` 冲突检测与建库向导（`svn_gitignore`）都走同一个遍历。

### 4.2 B 体检预跑并行

- `svn_cli` 新增按「道」并行的预跑 `run_ahead_lanes(path, lanes)`：每道一个线程、道内按顺序；结果按原来的键顺序交回，`adopt` 与之后的取用方式不变。
  `run_ahead` 保留为只有一道的情形。
- `svn_health::prefetch_floor_diffs` 传三道：可达性探测、本地 status、floor diff。空的道不起线程。
- 为什么安全：三类都是只读命令、互不依赖；起跑点仍是 `git add` 刚结束；结果按参数逐字匹配取用，体检取用的先后不变，
  所以「第一次连服务器失败 = NotChecked」的判定不变；每条结果（含失败）原样交回；`Drop` 等全部线程跑完，不留进程。
- 额外好处：断网时等的是几道超时里最长的一道，不再是相加。

### 4.3 C 发布前复核改读 wc.db

`still_valid` 读到的节点只给两处用（代码核对 2026-11-30）：

- `compute_map`（`svn_nodes.rs:116`）：路径集合、`node_rev`、`commit_rev`；`dir_revs`（`:87`）按「是别的节点的祖先」认目录。
- `judge_nodes`（`svn_sync.rs:210`）→ `judge`（`:385`）：`item` 是否为 unversioned / ignored / external / added / replaced（`:381`、`:421`），
  外加 `copied`、`author`、`wc_locked`（`:398`），以及 `node_rev`、`commit_rev`（回退与前进的判断）。

两处都不需要 modified、missing。

- 新增 `svn_wcdb::node_statuses(repo_root, whitelist) -> Result<Vec<NodeStatus>, String>`，照 `svn_wcdb::changelists` 的做法：
  从白名单往上找 `.svn/wc.db`，从 `EXTERNALS` 表递归 external（`MAX_EXTERNAL_DEPTH`），只读打开，格式必须是 31、`WORK_QUEUE` 必须为空、
  `WCROOT` 只有一个，全程不起进程。路径用 `repo_relative` 拼：单元那一段用白名单里的写法，往下用 wc.db 的。
- `still_valid` 改为：在 `bypass_scan_cache` 里先调 `node_statuses`，返回 `Err` 就走现在的 `enumerate_wcs` + `read_node_status`。
- 打点：query「wc.db node status」，meta 记节点数，退回时记原因。

推导规则（2026-11-30 临时仓库实测，SVN 1.14.5；PR-2 的 Task 2.0 补齐并写进决策日志）：

| 状态 | wc.db 里的样子 | 推出的节点 |
|---|---|---|
| 未改、已修改、丢失 | op_depth 0，presence normal | `node_rev` = revision，`commit_rev` = changed_revision；item 记 normal |
| `svn rm` | op_depth 0 normal + 上层 base-deleted | item deleted，`node_rev` / `commit_rev` 取 BASE |
| `svn add` | 只有上层 normal，repos_path 为空 | item added，两个 revision 都没有 |
| `svn cp` | 只有上层 normal，repos_path 不为空 | item added，copied，`node_rev` 没有，`commit_rev` = changed_revision |
| 排除、not-present | op_depth 0，presence excluded / not-present | 不列出 |
| 目录 external 的根 | EXTERNALS 表一行 | item external、没有 revision；再进它自己的 wc.db |
| 未版本控制、被忽略 | 没有 | 不列出（见下面的坑） |

坑与退回规则：

- `dir_revs` 的坑：`svn status` 会列出未版本控制的文件，一个只剩未版本控制文件的受控目录在 svn 路径下算目录、在 wc.db 路径下不算，floor 可能不同。
  规则：wc.db 推出的节点里没有任何子孙的受控目录，读它的磁盘目录列表；除 `.svn` 外有任何条目，整次返回 `Err`。
- 一个带 revision 的节点都没有时返回 `Err`（`parse_node_status` 在这种情况下报错，still_valid 随之拒绝；必须退回 svn 才能得到同一个结局，
  否则会变成 compute_map 失败 → Changed → 重来一次）。
- 以下一律返回 `Err`：`WC_LOCK` 非空；`ACTUAL_NODE` 有 conflict_data；有文件 external；有 switch；有 moved_to / moved_here；
  目录 depth 不是 infinity；replaced 的形态没实测对齐之前；没检出的目录 external（EXTERNALS 有行、磁盘上没有 wc.db）在 svn status 里的样子没实测对齐之前；
  任何认不出的 presence 或 kind。
- 收益要先实测：0.2–0.5 s 是估算。`svn_follow_scan_budget.rs` 的注释记过一次「现场 wc.db floor shape 每次 1.5 s」（11-21 使用报告）；
  `node_statuses` 要读白名单下约 5 万行 NODES，Task 2.1 完成后在大 fixture 上量一次。

## 5. 实现计划

两个 PR 各自建 worktree、各自独立 review。

| Task | 内容 | 验证 |
|---|---|---|
| **PR-1：A + B** | | |
| 1.0 | EnterWorktree，确认基点；落库计划与 decisions | `git log --oneline -3`、`git status --short` |
| 1.1 | 补打点：遍历（A 的那条）、前置校验里清点脏条目 | scan_budget 集成测试断言写出这两条记录 |
| 1.2 | A：walk 改用目录项类型，name-surrogate reparse point 走原逻辑；旧实现留作测试基准；对照测试 | 新对照测试、`svn_exclude`、`svn_init`、`svn_server_set`、`svn_gitignore`、`svn_sync_check`、`svn_sync_out_check` |
| 1.3 | B：按道并行的预跑；`prefetch_floor_diffs` 传三道 | 单元测试：几道真的同时在跑；`svn_cli` 集成：结果顺序对、某道失败原样交回、drop 等全部线程；`svn_follow_scan_budget`、`svn_health*` |
| 1.4 | 全量验证、独立 review、Draft PR | `cargo fmt --check` → `cargo clippy --all-targets` → `cargo test`（按测试二进制分批） |
| **PR-2：C** | | |
| 2.0 | 新 worktree；临时 SVN 仓库里补齐实测：replaced、move、switch、文件 external、树冲突、写锁、changelist、稀疏目录、没检出的 external | 实测表进 decisions |
| 2.1 | `svn_wcdb::node_statuses` 与全部退回条件；打点 | 单元测试 |
| 2.2 | 等价测试：同一工作副本分别走 wc.db 与 svn，`compute_map` 与 `judge_nodes` 结果逐项相同，并断言走了哪条路；每个退回条件一条 | 新测试文件全过 |
| 2.3 | `still_valid` 接入；改 `svn_follow_scan_budget.rs` 的遍数断言（复核那遍没了） | `svn_follow*`、`svn_follow_carry_sync`、R3c 相关测试 |
| 2.4 | 全量验证、独立 review、Draft PR | 同 1.4 |
| 3 | 两个 PR 都装机后，在 Client 仓库看下一次自动跟进的 perf 日志 | 见验收第 4、5 条 |

## 6. 验收

1. 两个 PR 各自通过 Rust 三项检查。
2. A：新旧遍历在全部对照 fixture 上结果相同；现有 junction 测试（`tests/svn_exclude.rs` 的三条）全过。
3. C：等价测试每个场景两条路结果相同，且断言了走的是哪条路；每个退回条件都有测试。
4. 装机实测（A+B）：perf 日志里出现「纳入集合核对：遍历磁盘」记录，平时 ≤ 3 s；体检预跑的几类命令时间上重叠；
   从 `git add` 开始到 `git write-tree` 开始的时长比改前少 3 s 以上（改前 15 次是 5.2–11.1 s，另一次 40.3 s）。
5. 装机实测（C）：发布前复核那段不再有全量 `svn status`，出现「wc.db node status」记录；若是退回，原因要能看懂。

## 7. 未决问题

- replaced、move 在 wc.db 里的具体形态没有实测，2.0 先测；测不齐的一律退回 svn。
- 判定（`svn_sync_status`，每次切回窗口、提交后都跑，2–3.5 s）同样只用节点字段，C 稳定后可以推广过去；不在本计划范围。
- 前置校验那约 1 秒：1.1 补打点后再决定要不要改。
