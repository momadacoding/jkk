# GPUI 迁移阶段 1c：提交详情与 diff — 实现计划

依据：`docs/superpowers/specs/2026-12-19-gpui-migration-design.md` 阶段 1；上一步 1b 见 `2026-12-21-gpui-graph-window.md`。

## 目标

在只读窗口里点选一个提交，看到它的完整信息、改动文件和每个文件的 diff。对照 Tauri 版 `CommitDetailView.tsx`。

## 约束

- 不加新依赖；`gpui/` 的 lint（禁 unwrap / panic / unsafe）照旧
- 只读：不调 git CLI，不写仓库
- 读取、转 patch、解析都在后台线程

## 重点防的输入

| 输入 | 应有的表现 |
|---|---|
| 快速连点不同提交 / 文件 | 只显示最后点的那个，旧结果丢掉 |
| 路径含空格、引号、制表符、中文 | diff 照常显示 |
| 新增、删除、纯改名、空文件、二进制 | 有行就显示行，没有就说明原因 |
| 超过 1000 个文件的提交 | 目录默认收起，点哪个文件读哪个 |
| 代码行本身像 diff 头（`-- x`、`@@ …`） | 当普通内容显示 |

## Task

1. **引擎**：`jkk_core::engine::graph::commit_message(path, id) -> Result<String>` 返回完整提交说明。`CommitNode.message` 只有标题，正文要另读。测试放 `src-tauri/tests/fixtures.rs`：多段正文原样返回；不存在的 id 报错
2. **`gpui/view/src/commit/file_tree.rs`**：移植 `fileTree.ts` 的 `buildFileTree` 和它的用例；加 `visible_rows(nodes, is_open)`，把树压成虚拟列表的行
3. **`gpui/view/src/commit/detail.rs`**：
   - `shown_time` / `rewritten_time`（移植 `commitTime.ts` 与用例）
   - `diff_scope(id) -> Option<String>`：git 提交为 `commit:<id>`；工作区伪行、`svn:` 节点为 `None`
   - `active_file(files, picked)`：选中的不在这次改动里就用第一个
   - `count_changes(hunks)`、`file_note(file)`（没有行可显示时的说明）
4. **`gpui/view/src/commit/patch.rs`**：`patch_text(&FileDiff) -> String`，把引擎的 hunk 转成 `Diff` 控件能解析的 patch。行数按实际行重算，路径一律加引号转义
5. **`gpui/app/src/detail.rs`**：详情面板（独立 `Entity`）。信息条、Commit 页（SHA、父、完整说明、文件列表）、Changes 页（文件树 + diff）。用真实解析器补「引擎 diff → patch → `DiffFile`」的往返测试
6. **`gpui/app/src/main.rs`**：行可点选；上图下详情，分隔条可拖；工作区伪行显示 `N changes` / `No changes`
7. **验证**：`gpui/` 与 `src-tauri/` 两侧检查；临时 fixture 仓库真实窗口截图；独立 review

## 不做

| 内容 | 放到 |
|---|---|
| 工作区文件列表 | 阶段 2，和暂存一起 |
| File Tree 页、diff 工具栏（忽略空白、分栏等） | 阶段 2，diff 面板与暂存共用 |
| 右键菜单、外部 diff、文件历史 | 阶段 3 |
| SVN 节点详情 | 阶段 4；现在的图不接合 SVN 历史，不会出现这种节点 |
| 文件监听刷新 | 1d |
