# 手动体检磁盘树沿用缓存索引 — 决策日志

对应第 103 号 issue。没有单独的计划文件，issue 正文就是计划。

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| T1 核对 issue 现状 | 完成 | issue 评论（范围缩到只剩体检） | 读代码：`precheck_include_set` 已在 PR 202 改成不哈希的预言 |
| T2 fixture 测试 | 完成 | `src-tauri/tests/svn_check_index.rs`（T6 之后 10 条）、`svn_respect.rs` 加 1 条 | 三处变异各自被测试抓到，见 T2 节 |
| T3 实现 | 完成 | `src-tauri/src/engine/svn_check_index.rs`，`check_current_baseline` 改调它 | `cargo test` 相关二进制全过 |
| T4 实测 | 完成 | 性能 fixture `svn-20k` 计时 | 磁盘树 3.4 s → 0.4 s，tree OID 相同 |
| T5 文档 | 完成 | spec §6.3.1「起步方式」一段 | — |
| T6 独立 review 修复 | 完成 | 见 T6 节：2 条重要、4 条小问题全部修掉 | `svn_check_index` 10 条，两处新变异各自变红 |

## T1

### 偏离计划

- issue 列了两处要改，`svn_sync_check.rs` 的 `precheck_include_set` 在 PR 202 已改成
  `dry_run_include_set_titled`（只 `ls-files -o`，不 `git add`），不再哈希。本 PR 只改体检。

### 计划的错误

- issue 表里把 `precheck_include_set` 列为「待改」：写 issue 时（2026-11-02）它确实还在从空索引 `git add`，后来被
  PR 202 顺带改掉。issue 没有更新，下一个人照表施工会去改一处已经不哈希的代码。已在 issue 下留言更正。
- issue 的方案（换成 `from_tree_keeping_stat`）对体检不成立，理由见 T2 / T3「偏离计划」。issue 自己写了「某一类
  错误确实会漏时，体检保留从空索引起步」，按那条退路，体检就不提速了；本 PR 换了缓存来源，绕开了这道两难。

## T2 / T3

### 偏离计划

- **issue 建议换成 `from_tree_keeping_stat`，没有照做。** 逐条核对 issue 列的四点风险，从基线树加真实索引
  的 stat 起步至少漏两类：
  1. 基线里多收的、W 之外的文件是已跟踪条目，`add -A -- <W>` 不摘，磁盘树跟着多出它，差异看不见。
  2. 过滤规则改过之后，真实索引里 stat 没变的条目留着旧规则的 blob，恰好与按旧规则录错的基线一致。
  第 1 类能靠事后剔除补救，第 2 类无从判断（不知道真实索引的条目是在什么规则下录的）。
- **改成缓存体检自己录出的索引**（`.git/mygitclient-check.index` + `.json` 说明）。缓存只来自从空索引起步的
  `git add` 链，和基线树、工作分支都无关，issue 担心的独立性问题不存在。代价是第一次体检仍然全量哈希，
  issue 的验收写的就是「重复跑」，满足。

### 为什么这么改是安全的

录出的树必须与从空索引录的逐字节相同，分三部分论证：

- **集合**：先用空临时索引 `ls-files -o --exclude-standard -- <W>`，并补上 `hidden_tracked_on_disk`，算出期望集合。
  这和预检、建库用的预言是同一个口径，不读文件内容。缓存里不在期望集合里的条目先剔掉，再 `add -A`、补回被挡住
  的文件。录完的 `ls-files` 必须等于期望集合，不等就丢掉结果、退回空索引。
- **blob**：缓存说明里记了录的时候每个文件的 `git check-attr`（text / eol / crlf / filter / ident /
  working-tree-encoding，来源由 git 合并好），以及配置（`svn_base_blobs::config_stamp` 加上 filemode / symlinks /
  ignorecase / precomposeunicode）。配置变了，整份缓存作废；某个文件的属性变了，就先把它剔掉，按新文件重新哈希。
- **mode**：普通文件条目都是 `git add` 新建或更新的，filemode=false 时沿用的也是 `git add` 给的 100644，与空索引一致。
  符号链接、子模块指针条目复用前一律剔掉（T6 第 1 条）。

剩下的风险只有 git 自身的 stat 信任：内容变了，但 size、mtime、ctime 都没变。`git status` 同样看不出来。

全程不碰真实索引、HEAD 和工作区。写入只限 `.git/` 下的两个缓存文件和临时索引，临时索引靠 `Drop` 清理。
写缓存时先删说明、再换索引、最后写说明，中途失败时下一次直接走空索引。

### 计划没写的坑

- 测试第一版把 `filter.*` 配置和属性一起改了，配置判据先把整份缓存作废，逐个文件的属性判据根本没测到（变异 2
  没变红）。改成先配过滤器、再只改属性。
- 测试第一版「新忽略规则」没断言 `reused`：拿掉剔除逻辑后，录完的集合核对会兜住、退回空索引，结果仍然正确，
  测试照样绿。补了 `assert!(got.reused)`，这样剔除逻辑本身也有测试钉住。
- 变异检查（改完即还原）：
  - 去掉「不在期望集合就剔除」：收窄白名单、新忽略规则两条变红。
  - 去掉逐个文件的属性判据：新增过滤属性那条变红，tree OID 不同。
  - 去掉配置判据：过滤器定义变化那条变红。
  - 复制缓存时不保留 mtime：第一版测试是普通的同长度改写，新 mtime 本来就让 git 看出变化，测不到 racy 判据。
    T6 换成真正的 racy 现场后，这条变异会变红。
- 跨进程（同一仓库开两个 jkk 同时体检）只靠进程内 `Mutex` 串行，不防跨进程。两边写进去的都是同一环境下的结果，
  配错的最坏后果是下一次多哈希几个文件。

## T6 独立 review（`/code-review high`）

| 条目 | 级别 | 处理 |
|---|---|---|
| 1. `core.symlinks=false` 时缓存里的 120000 条目会被沿用，磁盘树和空索引录的不同，好基线被报成 Lying | 重要 | 复用前剔掉所有非 100644 / 100755 的条目。新测试 `a_cached_symlink_entry_does_not_lend_its_mode_to_a_regular_file`：Windows 上建符号链接要特权，直接把缓存条目改成 120000 来摆现场；去掉剔除时变红 |
| 2. 首次录制时属性在哈希**之后**才读，录的过程中改了 `.gitattributes`，会把新属性配给旧 blob | 重要 | 期望集合、属性、配置统一在哈希之前读（`Rules::read`），两条路径共用；存缓存前再核一次集合，对不上就不存。这是时序问题，没有确定的复现办法，测试没覆盖 |
| 3. 同长度改写那条测试名不副实，没测到 racy 判据，也没断言用上了缓存 | 小 | 改成 `a_racily_clean_entry_is_rehashed_when_its_stat_still_matches`：关掉 trustctime，改内容后把文件和缓存索引的 mtime 都设成原值；断言 `reused`。复制时丢掉 mtime 的变异会变红 |
| 4. 决策日志缺「计划的错误」 | 小 | 补在 T1 |
| 5. 全局一把锁，不同仓库的体检互相等待 | 小 | 改成按 git 目录分锁 |
| 6. gc 清掉缓存独占的 blob 后，告警看着像 bug | 小 | 模块说明与告警文字写明这是预期原因之一；回退路径本来就会重写缓存 |

### 实测

`C:\Users\liuhao\workspace\perf-fixtures\svn-20k\wc`（git 纳入 6021 个文件），release 构建，临时计时程序量完已删：

| 轮次 | 磁盘树 | 是否用缓存 | 整次 `check_current_baseline` |
|---|---|---|---|
| 首轮（文件系统冷） | 12.6 s | 否 | — |
| 文件系统热、无缓存 | 3.4 s | 否 | — |
| 有缓存 | 0.40–0.42 s | 是 | 1.9–2.1 s |

各轮 tree OID 都是 `58fc13ad6b…`，体检结论都是 `Verified { rev: 201, … }`。
