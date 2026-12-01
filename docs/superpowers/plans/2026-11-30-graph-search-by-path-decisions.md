# 提交图按改动路径搜索 决策日志

计划：`2026-11-30-graph-search-by-path.md`。设计：`docs/superpowers/specs/2026-11-30-graph-search-by-path-design.md`。

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 1 git 改动路径 | 完成 | `engine/git_read.rs`（`commits_changed_paths`）、`engine/commit_paths.rs`、`commands/search.rs`、`tests/commit_paths.rs` | `cargo test --test commit_paths` 6/6 |
| 2 parse_log -v | 完成 | `engine/svn_xml.rs`、`svn_file_history.rs` 与 `tests/svn_log_cache.rs` 的字面量 | `tests/svn_log_paths.rs` 的真实 XML 用例；`svn_log_cache` 通过 |
| 3 SVN 换算与缓存 | 完成 | `engine/svn_log_paths.rs` | `cargo test --test svn_log_paths` |
| 4 SVN 命令 | 完成 | `engine/svn_log_paths.rs`、`commands/search.rs`、`lib.rs` | 同上 8/8；fmt、clippy 干净 |
| 5 前端匹配 | 完成 | `src/engine/commitSearch.ts`、`src/engine/searchPaths.ts`、`tests/vitest/commitSearch.test.ts`、`tests/vitest/searchPaths.test.ts` | vitest 通过 |
| 6 前端取数与界面 | 完成 | `src/store/repoStore.ts`（3 个 invoke 包装）、`src/store/searchPathsStore.ts`、`GraphView.tsx`、`RepoTab.tsx`、`styles.css`、`tests/vitest/GraphView.test.tsx`、`tests/vitest/searchPathsStore.test.tsx` | vitest 通过 |
| 7 验证 | 进行中 | `tests/svn_write_guard.rs`（放行表加 `search.rs`） | `pnpm build`、`pnpm test` 117 文件 / 2179 条；`cargo fmt --check`、`cargo clippy --all-targets` 干净；`cargo test` 分 9 批跑完全部 125 个测试二进制 + 库单测，全过；`pnpm tauri dev` E2E 见下；独立 review 已做，修复后复跑 `pnpm build`、`pnpm test`（117 文件 / 2181 条）、fmt、clippy、受影响的 9 个测试二进制 |

## 决策条目

### 设计阶段

- 偏离初稿：去掉「增量拉取顺带 `-v`」，只按需补拉。理由见设计 §10 第 4 条。
### Task 1

- 计划没写的坑：`git log -z --name-only --format=%x01%H` 的实际形状是 `\x01<oid>\0\n<路径>\0<路径>\0…`，第一条路径前多一个 `\n`，空提交只有头（2026-11-30 实测 git 2.51.2）。解析按 `\x01` 切记录、按 `\0` 切字段、去掉第一条的 `\n`。
- 计划没写的坑：worktree 隔离会拒绝在 scratch 目录里直接跑多条 git 命令；探格式的命令写进 scratch 里的脚本再跑。
- 为什么安全：只读。退回命令里的 oid 先校验全是十六进制再进命令行，结尾带 `--`，不会被当成选项或路径；空 oids 直接返回，不起进程。`or_cli` 对**任何**进程内错误都退回，包括 oid 不存在——那时 git 命令同样失败，结果是报错，前端把这一批当成「没有路径」。
- 偏离计划：无。`in_process_and_cli_agree` 用例把两条路的输出逐条比，子模块指针用例确认退回后仍能列出 `vendor/lib`。

### Task 2–4

- 计划没写的坑：开发机 ACP 是 1252，测试里 `svn add "Code/空 格.cs"` 收到的是 `??`；改成 `svn add Code --force`。`svn log -v --xml` 的路径本身是 UTF-8、已解码，解析无需特殊处理（用例断言 `/Code/空 格.cs`）。
- 计划没写的坑：`svn log -v` 也会列出目录本身（`/Other`、`/Code`），换算后保留成目录路径；搜索时按子串命中，不影响结果。
- 偏离计划：补拉不在后端再按 target 拆请求。先打 Repository Root，报错才逐个同仓库单元 URL 重试。
- 未验证：Repository Root 读不了、退回逐个 URL 的那条路。`file://` fixture 上做不出路径级权限，只能在有 authz 的服务器上验。
- 为什么安全：只读 SVN（`svn info`、`svn log`），写的只有 `.git/mygitclient-svnpaths.json`，原子写，进程内锁保护读-改-写；历史缓存 `mygitclient-svnlog.json` 不动（用例确认）。路径文件坏了、版本或 uuid 不符都降级成空。

### Task 5–6

- 偏离计划：取数 hook 放在 `RepoTab`，不放在 `GraphView`。切到 Local Changes / 文件历史时 GraphView 会卸载，放里面的话回来要重读；与搜索词由 RepoTab 保管同一个理由。
- 计划没写的坑：`String.prototype.replaceAll` 不在 tsconfig 的 lib 里，`pnpm build` 报 TS2550；改用 `replace(/\\/g, '/')`。
- 计划没写的坑：hook 每轮收尾都会 patch 状态；patch 总是生成新对象时，上层每次渲染都会让 effect 再跑一轮。组件测试里每次渲染传新数组，直接死循环（vitest 挂住）。改为值没变就返回原对象，空结果不换 `lookup` 的引用；离线后本地也没有的 revision 记成试过，不反复读。
- 计划没写的坑：E2E 里补拉失败时，搜索栏上是整段 svn 原文（带 `[svn_cli]`、完整 URL、CRLF）。加 `shortPathError`：连不上 / 没权限各一句话，其余取第一行、截到 80 字，完整错误进 console。E170013（连不上）在 E2E 里实测；其余错误码按 svn 常见含义列入，**未逐个核实**，认不出的退回第一行原文，不会说错。
- 偏离计划：路径到达后命中变多时不自动跳转，只更新计数（`无匹配` → `- / 2`），按 Enter 再跳。沿用 graph-search 的既定行为「自动跳转只跟着输入走」，图刷新与路径到达都不拽选中。后续可考虑「原来无匹配、第一次有命中时跳一次」。

### Task 7

- 计划没写的坑：`tests/svn_write_guard.rs` 要求 `commands/` 下每个命令都分好类，新文件 `search.rs` 没登记时 `every_command_outside_the_vcs_trait_is_classified` 失败。三条命令都是只读（SVN 两条只写 `.git` 里的路径文件），加进 `NOT_GIT_ONLY`。
- 计划没写的坑：一次跑 23 个 SVN 测试二进制超过 10 分钟被杀（不是失败）；拆成每批 7–9 个。
- E2E（2026-12-01，`pnpm tauri dev --config` 换 identifier 隔离，CDP 驱动；核对过 `app.exe` 在本 worktree 的 `target\debug\` 下）：
  - git fixture：`read_commit_paths` 3 个提交 11 ms；参数名写错报 `missing required key oids`；空 oids 返回空。搜索框输入 `MapMarchMgr`：先显示「无匹配」，路径到达后 `1 / 2`，高亮的正是改过它的两个提交。
  - SVN 混合 fixture（经 `svn_init_hybrid` 初始化，r1–r3 + 一个本地提交）：补拉前 `svn_read_log_paths` 返回空；`svn_fetch_log_paths` 参数名写错报 `missing required key revs`。搜索后高亮本地提交、r2、r1，不高亮 r3；`.git/mygitclient-svnpaths.json` 写出 3 个 revision。
  - 把 SVN 仓库挪走、删掉路径文件后重载再搜：本地提交照样命中，计数旁显示「SVN 提交的改动文件没补到（连不上 SVN 服务器）」。
  - 验完删掉 `%APPDATA%` / `%LOCALAPPDATA%` 下的 `com.momadacoding.jkk.e2esearch`。

### 独立 review（2026-12-01，opus review agent，审 `240b57a`）

结论：无高危，4 条中危、8 条低危。处理如下（修复见第二个提交）：

| 条目 | 处理 |
|---|---|
| 中 1：Root 的 `svn info` 失败时直接报错，退回逐个 URL 的路走不到 | 修：Root 拿不到 HEAD 时取各同 uuid 单元 URL 的最大 HEAD，改动也直接逐个单元拉 |
| 中 2：退回时部分 URL 失败，残缺结果被永久落盘 | 修：`Fetched::{Complete, AllUnits, Partial}`；只有拿全的组落盘，`Partial` 只返回给这次搜索 |
| 中 3：路径文件存换算后的本地路径，白名单 / external 变了不作废 | 修：改存仓库根相对的原始 SVN 路径（`svnPaths`），每次读时按当前单元换算。版本号仍是 1：本功能还没发布过，不存在旧格式文件 |
| 中 4：一次补拉失败后这个标签页永不再联网；错误提示一直挂着；写缓存失败让整次补拉报错 | 修：搜索从空变非空时清掉离线标记、试过的集合和错误；后端 `store` 失败只记日志、仍返回数据 |
| 低 5：跨仓库 external 的 `svn:N` 节点会挂上主仓库同号 revision 的路径 | 不修，记录：图上本来就把多个 target 的 revision 按号合并，`check_single_repository` 在 preflight 里拦跨仓库；要区分得让节点带 uuid，超出本期 |
| 低 6：一批里有一个坏 oid，整批 200 个都没路径 | 不修，记录：oid 都来自本仓库的 `load_graph`，坏 oid 只可能是对象库损坏；退回到逐个重试会把一次损坏放大成 200 次进程 |
| 低 7：计划要求的非 UTF-8 退回用例没做，日志却写「偏离计划：无」 | 修：补 `non_utf8_file_name_falls_back_to_git`（`git mktree` 造 Latin-1 名字），断言进程内报错、退回后列出 `caf\u{fffd}.txt`。前面 Task 1 的「偏离计划：无」不对，以此条为准 |
| 低 8：性能目标没有测量 | 修：补 `#[ignore]` 的 `perf_5000_commits_in_batches_of_200`（fast-import 造 2000 文件的树 + 5000 个提交）。实测 debug 1151 ms、release 371 ms，release 达到 1 s 目标。`svn log -c` 在 https 上的往返次数仍未核实，留到 jkk 验收 |
| 低 9：路径文件每批整份读写；前端每批全量重建索引 | 不修，记录：一次请求只写一次；8000 个 revision 时约 80 批，可接受。真遇到再改成攒批写 |
| 低 10：标签关掉后那一轮继续发请求 | 修：`unmounted` 标志并进 `live()`，每批开始前检查；补用例 |
| 低 11：切仓库时「正在读取」被随后的重置 effect 盖掉 | 修：重置 effect 移到读数 effect 之前 |
| 低 12：「切仓库」用例删掉守卫也照样通过 | 修：改成旧仓库那一批在切换后失败，断言新仓库的 `gitError` 为空；临时去掉 `patch` 里的 `live()` 检查，确认这条用例会失败，再恢复 |

### 环境

- 计划没写的坑：本机没有用户的 jkk 仓库（`D:\Program\trunk\Client` 不存在），设计 §3 的实测数字与最终验收（输入 `MapMarchMgr`）只能在那台机器上做；这里只用 fixture 验证。
