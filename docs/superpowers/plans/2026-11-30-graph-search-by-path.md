# 提交图按改动路径搜索 实现计划

设计：`docs/superpowers/specs/2026-11-30-graph-search-by-path-design.md`。
决策日志：`2026-11-30-graph-search-by-path-decisions.md`（同目录）。

每个 Task 先写失败测试，再写实现，跑对应侧的验证后在决策日志里更新进度。

## Task 1：git 提交的改动路径（Rust）

- `src-tauri/src/engine/git_read.rs`：新增 `pub fn commits_changed_paths(repo, oids) -> Result<Vec<(String, Vec<String>)>>`。打开一次仓库，`sha1_repo` / `no_replace` 各一次；每个 oid：`find_commit`，第一个父提交的树或 `None`，`diff_trees` 收集路径。
- `src-tauri/src/engine/commit_paths.rs`（新）：`CommitPaths { oid, paths, truncated }`、`MAX_PATHS = 5000`、`read_commit_paths(repo, oids)`。空 oids 直接返回空；`or_cli` 退回 `git log --no-walk=unsorted --format=%x01%H -z --name-only --no-renames --diff-merges=first-parent --root --no-show-signature <oids>`，解析 NUL 分隔输出（先在 fixture 上实测格式）。
- `src-tauri/src/commands/search.rs`（新）：`#[tauri::command(async)] read_commit_paths(path, oids)`，在 `lib.rs` 注册。
- 测试 `src-tauri/tests/commit_paths.rs`：普通 / 合并 / 根 / 重命名 / 子目录 / 空 / 不存在 / 截断 / CLI 退回与进程内一致（非 UTF-8 文件名触发）。

## Task 2：`parse_log` 解析 `-v` 的路径（Rust）

- `SvnLogEntry` 加 `paths: Vec<String>`；`parse_log` 读 `<paths><path>` 的文本。改 5 处字面量。
- 测试：在 fixture svnadmin 仓库上跑真实的 `svn log --xml` 与 `svn log -v --xml`，各断言一次。

## Task 3：SVN 路径换算与路径缓存（Rust）

- `src-tauri/src/engine/svn_log_paths.rs`（新）：
  - `RevPaths { rev, paths, truncated }`；
  - `to_repo_paths(units, main_uuid, svn_paths) -> (Vec<String>, bool)`：解码、最长前缀、大小写不敏感、丢弃不在单元下的、去重排序、截断；
  - 路径缓存 `PathsCache { version, uuid, revs }` 的 `read_paths_cache` / `write_paths_cache`（原子写）。
- 测试 `src-tauri/tests/svn_log_paths.rs`：换算的各形态（纯函数，手造 `WcIdentity`）；缓存缺失 / 坏 JSON / 版本 / uuid / 往返。

## Task 4：SVN 读本地与按需补拉的命令（Rust）

- `svn_log_paths.rs`：`read_log_paths(repo, revs)`（只读文件 + `units_cached` 取 uuid）、`fetch_log_paths(repo, revs)`（空 revs 不起进程；滤掉高于 HEAD 的；每 100 个一组 `svn log -v --xml -c … -- <repos_root>`，失败退回逐个同 uuid target；请求了没返回的记空；进程内锁保护读-改-写）。
- `commands/search.rs`：`svn_read_log_paths`、`svn_fetch_log_paths`，注册。
- 测试：fixture svn 仓库 + `init_hybrid`：补拉后路径正确、写进文件；`svn_read_log_paths` 在补拉前返回空、补拉后返回有；空 revs。

## Task 5：前端匹配（TS）

- `src/engine/commitSearch.ts`：`SearchEntry.paths`；`buildSearchIndex(commits, refs, paths?)`，`paths` 为 `{ git: ReadonlyMap<string, string[]>, svn: ReadonlyMap<number, string[]> }`；`termMatches` 增路径判断，`\` → `/`。
- `src/engine/searchPaths.ts`（新）：`missingGitOids`、`missingSvnRevs`、`chunk`、状态文案 `searchPathNote`。
- 测试：`commitSearch.test.ts`、`searchPaths.test.ts`。

## Task 6：前端取数与界面（TS）

- `src/store/repoStore.ts`：导出 `readCommitPaths` / `svnReadLogPaths` / `svnFetchLogPaths` 三个 invoke 包装。
- `src/store/searchPathsStore.ts`（新）：hook `useSearchPaths(repoPath, commits, searching, isSvn)`，管 Map、分批、单飞、`samePath` 守卫、状态。
- `GraphView.tsx`：新 props `searchPaths`、`searchPathNote`；提示文字；计数旁的状态。`RepoTab.tsx` 接线。
- 测试：`GraphView.test.tsx` 路径命中与状态文案。

## Task 7：验证

- 前端：`pnpm build`、`pnpm test`。
- Rust：`cargo fmt --check`、`cargo clippy --all-targets`、按测试二进制分批 `cargo test`。
- `pnpm tauri dev` + fixture 仓库确认三条新命令调得通。
- 独立 review（`/code-review` 或 review subagent），修高危问题。
