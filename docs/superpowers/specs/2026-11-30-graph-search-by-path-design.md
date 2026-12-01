# 提交图按改动路径搜索 设计

状态：方案已选（B：git 提交和 SVN 提交都能按路径搜）。2026-11-30 对照 0.10.5 源码（`3446ac0`）核对过一遍，修正见文末「核对记录」。实现计划：`docs/superpowers/plans/2026-11-30-graph-search-by-path.md`。

## 1. 背景

提交图搜索（`src/engine/commitSearch.ts`）只在已加载的提交上做前端匹配，字段是：标题、作者、ref 名、hash 前缀（≥ 4 位）、SVN revision。用户想输入 `MapMarchMgr` 就找到所有改过 `LuaScripts/Map/MapMarchMgr.lua` 的提交，现在做不到：提交图和 SVN 历史缓存里都没有「每个提交改了哪些文件」。这是 `docs/superpowers/plans/2026-11-27-graph-search-decisions.md`「遗留」里的第 2 条。

文件历史（2026-11-27 设计，后端 `svn_file_history`）已经能显示一个文件真实的 SVN 提交，但用户得先知道完整的文件、一次只能看一个文件，提交图里也不会高亮。用户知道这一点之后，仍然选了在提交图里直接搜。

## 2. 目标与非目标

目标：

- 搜索词能命中改动路径：图上的 git 提交行、SVN 节点，以及收进 SVN 节点的已交付本地提交。已交付提交命中时落在收着它的那个 SVN 节点上，与现有 `deliveredFrom` 的文本匹配一致。
- 匹配规则沿用现有的：按空白拆词，每个词都要命中同一行（AND）；一个词可以命中文本字段，也可以命中某条改动路径。
- 文本搜索保持同步、即时；路径数据还没准备好时照样能搜文本，并提示路径部分还在加载。
- 只读数据，不改仓库、不改工作副本。

非目标（本期不做）：

- 搜正文、搜超出已加载范围的历史（graph-search-decisions 的方案 C，仍是遗留）。
- 重命名追踪：按 `--no-renames` 处理，重命名记成「删旧路径 + 加新路径」，两个路径都能搜到。
- 在行上标出「命中的是哪个文件」，列为后续。
- 跨仓库 external（uuid 与主仓库不同的工作副本）的 SVN 路径：revision 号属于另一个仓库，没法和图上的节点对上，本期不收。

## 3. 已核实的事实

| 事实 | 位置 |
|---|---|
| 提交图由 `load_graph`（`commands/graph.rs:4`）→ `engine::graph::load`（`graph.rs:88`）加载，libgit2 revwalk，`limit = 5000`（:122），`message` 只有标题；加载时不算改动路径 | `src-tauri/src/engine/graph.rs` |
| SVN 模式下 baseline commit 不上图，换成 SVN 节点；已交付的本地提交收进 SVN 节点的 `deliveredFrom` | `src/engine/svnGraph.ts` 的 `spliceHistory` |
| 搜索索引只在搜索时用 `useMemo` 建，`findMatches` 同步执行，只有自动跳转有 150 ms 防抖；目前没有任何 `invoke` | `src/components/GraphView.tsx:92-96`、`:28` |
| 搜索框的提示文字写着只搜标题、作者、hash、分支名 | `GraphView.tsx:396-401` |
| SVN 历史拉取是 `svn log --xml -r … --limit N -- <url>`，不带 `-v`；`SvnLogEntry` 只有 revision / author / date / message，且没有 `Serialize` | `svn_log.rs:91`、`svn_xml.rs:1070` |
| `parse_log` 有两个调用方：`svn_log::fetch_range` 与 `svn_file_history::fetch_segment` | `svn_log.rs:93`、`svn_file_history.rs:323` |
| 孤儿基线锚点由 `fetch_anchor` 对 **Repository Root** 单独拉（`-r N:N`），打给白名单 URL 会拿到空结果 | `svn_log.rs:118` |
| SVN 历史缓存 `.git/mygitclient-svnlog.json`，`CACHE_VERSION = 1`，`CachedRev` 没有路径；改字段语义必须升版本，旧文件整份作废 | `svn_log_cache.rs:1`、`:26-27`、`:32` |
| 拉取 target 是每个白名单工作副本的 URL；`WcIdentity` 有 `wc_root`（**相对仓库根、正斜杠**，不带盘符）、`url`、`repos_root`、`uuid` | `svn_log.rs:373`、`svn_wc.rs:6-35` |
| `WcIdentity.url` 是**百分号编码过的**（空格 `%20`、中文是 UTF-8 的 `%XX`）；`svn log -v` 给的路径是解码后的原文；解码用 `svn_tombstone::decode_url` | `svn_tombstone.rs:233-237` |
| 本地路径到服务器 URL 的换算已有 `unit_of`（最长 `wc_root` 前缀、ASCII 大小写不敏感）/ `server_url` / `units_cached` | `svn_wc.rs:227`、`:250`、`:280` |
| 只比路径的树比较 `git_read::tree_changes`：逐层比，OID 相同的子树整棵跳过（`diff_trees`）。libgit2 `diff_tree_to_tree` 在 2 万文件的树上一次 64–150 ms，所以不用它 | `git_read.rs:381-402` |
| `tree_changes` 遇到**路径不是 UTF-8、子模块指针**时不是跳过，而是整次返回 `git_read_unsupported`；SHA-256 仓库、`refs/replace`、grafts、shallow 同样报错。调用方一律经 `git_read::or_cli` 退回 `git diff-tree`（例：`svn_follow_disk::touched_paths`） | `git_read.rs:212`、`:241-264`、`:484-499` |
| UTF-8 检查在「两边相同就跳过」**之前**：被比较到的那一层目录里只要有一个非 UTF-8 名字，即使它没改也会报错 | `git_read.rs:492-496` |
| `tree_changes` 吃 revspec 字符串，每调一次都 `Repository::open` + `sha1_repo` + `no_replace`；能接空树（`None`）的 `diff_trees` 是私有的 | `git_read.rs:390-402` |
| 详情面板的单提交 diff 对第一个父提交比较，根提交对空树 | `src-tauri/src/engine/diff.rs` 的 `scope_trees` |
| 所有 `#[tauri::command]` 必须是 `(async)`，有测试扫源码 | `src-tauri/tests/commands_are_async.rs` |

实测（2026-11-30，用户的 `D:\Program\trunk\Client`，只读；本次核对的机器上没有这个仓库，数字未复核）：

- `svn log -v --xml -l 200 <Client URL>`：XML 291 KB，耗时 971 ms；200 个 revision 共 1316 条路径，每个 revision 的路径数中位数 3、p90 14、最大 63；路径平均 87 个字符。
- 现有 SVN 历史缓存 2.2 MB，23 个 target，约 8000 条记录（同一个 revision 可能出现在多个 target 里）。

实测（2026-11-30，临时 svnadmin fixture，SlikSvn 1.14.2，`file://`）：

- `svn log -r 1 -r 3 -r 4 <url>` 与 `svn log -c 1,3 <url>` 都只返回指定的 revision。
- 指定的 revision 没碰过 target 时**不列出、退出码 0**，不报错。
- https / svn:// 协议上未核实。

## 4. 设计

### 4.1 匹配规则（`src/engine/commitSearch.ts`）

- `SearchEntry` 增加 `paths: string`：这一行所有改动路径，小写，用换行隔开（同 `text` 的做法，换行保证不会跨路径拼出命中）。已交付提交的路径并进收着它的 SVN 节点。
- 路径统一为仓库根相对路径、`/` 分隔，与 git 提交的路径形式一致；SVN 路径按 4.3 换算。
- `termMatches` 在现有判断之外加一条：路径里包含这个词（词里的 `\` 先换成 `/`，用户可能从资源管理器复制 Windows 路径）。
- 路径数据还没到的行，`paths` 为空，只按文本匹配。

### 4.2 git 提交的改动路径

新增 Tauri 命令 `read_commit_paths(path, oids: Vec<String>) -> Vec<CommitPaths>`：

```rust
pub struct CommitPaths {
    pub oid: String,
    pub paths: Vec<String>,
    /// 超过上限时只给前 N 条
    pub truncated: bool,
}
```

- 在 `git_read.rs` 里新加一个批量入口：每批只打开一次仓库、只做一次 `sha1_repo` / `no_replace`，逐个提交调私有的 `diff_trees`。对第一个父提交比（与详情面板一致），根提交对空树（`None`）比。不直接循环调用 `tree_changes`。
- 进程内读不了（`git_read_unsupported`，含非 UTF-8 路径、子模块指针、替换对象等）时整批经 `git_read::or_cli` 退回 **一条** `git log --no-walk=unsorted --name-only -z --no-renames --diff-merges=first-parent --root` 命令，不逐个提交起进程。
- 提交不可变，结果按 oid 永久有效。前端存一份 `Map<oid, paths>`，本次会话内不重复读；换仓库时清空。
- 什么时候读：搜索开始时（搜索词从空变成非空），以及搜索期间图上出现新的行时，把图上 git 行和 `deliveredFrom` 里还没有路径的 oid 分批（每批 200 个）交给后端，读到一批就刷新一次匹配。不在加载图时读。
- 被否：每按一次键就跑一次 `git log -- <pathspec>`。每个词都要起进程、遍历历史，`**/*词*` 这种 glob 也剪不掉子树，结果还没法跨按键复用。

### 4.3 SVN revision 的改动路径

单独存一个缓存文件 `.git/mygitclient-svnpaths.json`，不动现有的 `mygitclient-svnlog.json`：

```json
{ "version": 1, "uuid": "<仓库 uuid>",
  "revs": { "72020": { "svnPaths": ["/trunk/Client/LuaScripts/Map/MapMarchMgr.lua"], "truncated": false } } }
```

存的是 `svn log -v` 给的**仓库根相对原始路径**，不是换算后的本地路径；每次读时用当前的单元换算。白名单改了、`svn update` 带来新的 external 之后，原来没落在单元下的路径也能搜到（独立 review 中危第 3 条）。

为什么不往 `CachedRev` 里加字段：

- 主缓存是「打开仓库先把图画出来」的唯一依据。按 `svn_log_cache.rs:26` 的规矩，改字段语义要升版本、旧文件整份作废，升级后第一次打开就要联网重拉全部历史才能画出 SVN 节点。
- 23 个 target 里同一个 revision 会重复出现，按 revision 单独存可以去重。
- 失败隔离：路径文件坏了、版本不认识、uuid 对不上，都按「没有路径」处理，搜索退化成只搜文本，图不受影响（与主缓存「降级成空、不抛错」的原则相同）。

路径换算（`svn log -v` 给的是仓库根相对、**已解码**的路径，如 `/trunk/Client/LuaScripts/…`）：

1. 只用 uuid 与主仓库相同的工作副本单元（见非目标）。
2. 每个单元：`decode_url(url)` 去掉 `decode_url(repos_root)` 得到它在 SVN 仓库里的前缀（如 `/trunk/Client`），**两边都要先解码**，否则带中文或空格的路径永远对不上。
3. 一条 SVN 路径取**最长**匹配的前缀（嵌套 external 比外层具体），ASCII 大小写不敏感（同 `unit_of`），换成该单元的 `wc_root` + 剩余部分。
4. 不落在任何单元下的路径丢掉：图上本来只有这些 target 的历史，留着只会占体积，还会让 `trunk` 这类词命中一切。

数据怎么来（只在搜索时按需补，不改现有拉取；与初稿的差异见「核对记录」第 4 条）：

1. 只读本地：`svn_read_log_paths(path, revs)`，读路径文件，不联网，测试约束同 `svn_read_log_never_touches_the_network`（`src-tauri/tests/svn_backend.rs:704`）。
2. 按需补拉：`svn_fetch_log_paths(path, revs)`，联网。把还没有路径的 revision 每 100 个一组，发 `svn log -v --xml -c r1,r2,… -- <Repository Root>`（与 `fetch_anchor` 同样打给 Repository Root：一条命令覆盖所有 target，且路径在 HEAD 上被删掉也不影响）。Repository Root 读不了时，HEAD 取各同 uuid 单元 URL 的最大值，改动逐个单元 URL 拉、合并结果。高于 HEAD 的 revision 先滤掉，免得一条 `No such revision` 炸掉整组。拿全了的组里，请求了但没返回的 revision 记成空列表，下次不再补；有单元 URL 失败的组只返回给这次搜索、不落盘。
3. 补拉结果写回路径文件（进程内一把锁保护「读-改-写」，原子写同 `write_cache`）。写不进去只记日志，这次搜索照样用拉到的数据。

`svn_xml::parse_log` 要能解析 `<paths><path action="M" kind="file">…</path></paths>`；不带 `-v` 时没有这个节点，`paths` 为空，现有两个调用方行为不变。

### 4.4 界面

- 改提示文字（`GraphView.tsx:396-401`）：说明也会搜改动的文件路径，以及路径来自哪里。
- 搜索栏的计数旁加状态：「正在读取改动文件…」「正在从服务器补 N 个 SVN 提交的改动文件…」。补拉失败（连不上服务器、没权限）只写一行提示，不弹框，文本照样能搜。有提交只存了部分文件时提示「K 个提交只存了部分文件」。
- 不改「高亮 + 跳转、不过滤」的交互。

## 5. 失败与边界

| 情形 | 处理 |
|---|---|
| `oids` / `revs` 为空 | 直接返回空，不起任何 git / svn 进程（AGENTS.md §6.2：空参数列表不能变成「全部」） |
| oid 不存在、对象损坏 | 映射为 `GitError`，那一批路径缺失，搜索退化成只搜文本；同一批不在本次会话里反复重试 |
| 路径不是 UTF-8、涉及子模块指针、替换对象 / shallow / SHA-256 | 进程内批量读整批报 `git_read_unsupported`，经 `or_cli` 整批退回一条 `git log` 命令 |
| 超大提交（美术一次交几万个文件） | 每个提交 / revision 最多存 5000 条，`truncated = true`；搜索栏提示「有 K 个提交只存了部分文件」 |
| 搜索期间图刷新、切仓库 | 结果按 oid / rev 记，本身不会过期；写回前用 `samePath` 守卫，同 `refreshSvnBranchesBehind`；换仓库清空已读结果 |
| 补拉期间又开始新的搜索 | 同一时间只跑一个补拉任务，已经在补或补过的 revision 不重复请求 |
| 补拉失败（断网、没权限） | 这次搜索不再联网，计数旁写一句「连不上 SVN 服务器」之类；清空搜索框再搜时重试一次 |
| Repository Root 读不了、部分单元 URL 也失败 | 拿到的只给这次搜索用，不写进路径文件，免得把残缺结果永久记下 |
| 标签关掉时还在读 | 那一轮不再发请求、不再写状态 |
| 路径文件损坏、uuid 不符 | 整份丢弃，按「没有路径」处理，下次补拉时重写 |
| 跨仓库 external 的 revision | 不换算（见非目标） |
| 纯 git 仓库 | 没有 SVN 部分，只走 git 那一路 |

## 6. 性能

- SVN：按实测，每 200 个 revision 约 1300 条路径；换算、去重之后路径文件预计在 MB 量级（待在用户仓库实测确认）。只在搜索时读，不进打开仓库的关键路径。
- git：用户仓库图上的本地提交只有几百个，逐层比较跳过相同子树，单个提交预计毫秒级。5000 条的纯 git 仓库用 fixture 实测，目标是第一次搜索后 1 s 内路径全部到位，之后命中即时。
- 前端：`paths` 字符串只在搜索时进索引，不搜就不建，沿用现有做法。

## 7. 测试与验收

Rust（`src-tauri/tests/`，全部用临时 fixture 仓库）：

- `read_commit_paths`：普通提交、合并提交（只对第一个父提交比）、根提交（对空树）、重命名（两个路径都有）、只改子目录的提交（跳过相同子树后结果仍然完整）、空 oids、不存在的 oid、超过上限时 truncated、非 UTF-8 / 子模块时退回 git 命令且结果与进程内一致。
- `svn_xml::parse_log`：带 `-v` 和不带 `-v` 的真实输出都要测（用 fixture svnadmin 仓库生成，不手写 XML）。
- 路径换算：去掉 target 前缀、丢弃不在 target 下的路径、嵌套单元取最长前缀、URL 里的中文和空格（编码 vs 解码）、前缀大小写不同、跨仓库单元不参与。
- 路径缓存：缺文件、坏 JSON、版本不认识、uuid 不符都降级成空；读写往返一致；`svn_read_log_paths` 不联网；`svn_fetch_log_paths` 空 revs 不起进程。

前端（`tests/vitest/`）：

- `commitSearch.test.ts`：只按路径命中；文本和路径的 AND 组合（一个词命中标题、另一个命中路径）；`\` 输入；已交付提交的路径算到 SVN 节点；paths 为空时行为不变。
- `GraphView.test.tsx`：路径到达后计数更新；加载状态与失败提示。

验收：在用户仓库里输入 `MapMarchMgr`，能高亮 r72020、r71997 这类 SVN 节点，以及改过它、还没交付的本地提交；按 AGENTS.md §5.1 跑完前后端两侧的验证，并在 `pnpm tauri dev` 里确认新命令确实调得通。

## 8. 未决问题

1. 每个提交 / revision 的路径上限，初定 5000，按实测再定。
2. SVN 旧路径只在搜索时补，还是空闲时也在后台慢慢补。本设计只在搜索时补。
3. ~~`svn log` 能不能一次传多个不连续的 `-r`~~：能，见 §3 实测（`file://`）；服务器协议上待用户仓库验收时确认。

## 9. 被否方案

| 方案 | 为什么不选 |
|---|---|
| A：只搜 git 提交 | SVN 工作副本里大部分行是同事的 SVN 提交，只搜 git 覆盖不到主要场景 |
| C：只加文件历史入口 | 文件历史已能看到真实的 SVN 提交，但要先知道完整文件、一次只看一个，提交图里也不高亮。用户知道这些之后仍选 B |
| 加载图时就把所有提交的路径算好 | 每次刷新都要多付这份代价，可不搜的时候根本用不上 |
| 往主缓存 `CachedRev` 里加路径并升版本 | 升级后第一次打开要联网重拉全部历史才画得出图，理由见 4.3 |
| 每次按键跑 `git log -- <pathspec>` | 见 4.2 |
| 现有增量拉取（`svn_fetch_log`）顺带 `-v` | 见「核对记录」第 4 条 |

## 10. 核对记录（2026-11-30）

初稿与源码核对后的修正：

1. 初稿 §5 写「路径不是 UTF-8、涉及 gitlink：与 `tree_changes` 一样跳过」。实际 `tree_changes` 整次报错，由调用方退回 git 命令；且 UTF-8 检查在「未变化跳过」之前。改为整批退回一条 `git log`（4.2、§5）。
2. 初稿 §4.2「复用 `tree_changes`」：它每次调用都重新打开仓库，也不接空树。改为在 `git_read.rs` 新加批量入口，复用私有的 `diff_trees`。
3. 初稿 §4.3 换算路径时没有解码 URL。`WcIdentity.url` 是编码过的，`svn log -v` 的路径是解码后的。两边先 `decode_url`。
4. 初稿的数据来源第 1 条「现有增量拉取改成带 `-v`」去掉，只保留按需补拉。理由：
   - `fetch_log` 还包括往下翻页和对 Repository Root 的锚点拉取，初稿只提了增量；三条路都要改，且都在「打开仓库先画图」的路径上，失败模式会波及主缓存。
   - target 里有跨仓库 external 时，它的 `-v` 路径属于另一个仓库，混进路径文件会错配。
   - 代价是首次搜索时新到的 revision 要多一次联网（每 100 个 revision 一条命令）。
5. 初稿 §7「Windows 盘符和大小写形态的 `wc_root`」不成立：`wc_root` 相对仓库根、正斜杠、无盘符。改为测 URL 前缀大小写、嵌套单元最长前缀、编码路径。
6. 初稿未决问题 3（多个不连续 `-r`）已在 fixture 上实测可行。
