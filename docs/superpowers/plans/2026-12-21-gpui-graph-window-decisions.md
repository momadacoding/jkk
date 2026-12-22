# GPUI 迁移阶段 1b：GPUI 窗口与提交图 — 实现日志

计划：[2026-12-21-gpui-graph-window.md](2026-12-21-gpui-graph-window.md)

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| 1 pathData 移植 | 完成 | `gpui/view/src/graph/paths.rs` 的 `segment_points` | 9 个用例与 `pathData.test.ts` 一一对应 |
| 2 app crate | 完成 | `gpui/app/`（`jkk-gpui`） | `cargo build` / clippy `-D warnings` 通过 |
| 3 打开仓库 | 完成 | 命令行参数、目录选择框、工具栏「打开…」 | 临时 fixture 仓库与本仓库（只读）都能打开 |
| 4 提交图渲染 | 完成 | `gpui/view/src/graph/model.rs`、`gpui/app/src/{main,paint,text}.rs` | 截图核对；滚动 25 格后线与圆点仍对齐 |
| 5 验证 | 完成 | | `gpui/` 下 fmt / clippy / test（app 7、view 136）全过；release 版启动后保持运行 |

## 决策条目

### 全局

- **叠加 PR**：1a（PR 257）还没合并，1b 从它的分支切出、PR 的 base 指向它。合并顺序：先 257 再本 PR（AGENTS.md §4.5）。 PR 257 已于 2026-12-21 前后 squash 合入，本分支随后合入 master：1a 的提交在两边各有一份，git 判成 add/add 冲突；以 1a 分支末端为共同基点做三方合并后没有冲突，`gpui/` 内容不变。
- **依赖授权**：gpui-kit 1.0 沿用原型（`prototypes/gui-spike/gpui-proto`）同一版本，授权来源见 1a 决策日志。`jiff = "1"` 是 gpui-component 已有的依赖（默认 feature 含系统时区），直接用不新增 crate。加入 gpui-kit 后 `gpui/Cargo.lock` 里与 Tauri 版共用的 git2 / libgit2-sys / rusqlite / serde_json 等版本不变（逐个核对过）。
- **dev 构建给依赖开优化**（`[profile.dev.package."*"] opt-level = 2`）：GUI 在 debug 下也要流畅；自己的 crate 不开，jkk-view 的测试照样编得快。

### Task 1、4

- **偏离计划（模型放哪）**：计划只说「渲染」，实际把伪行、HEAD、游离 HEAD、圆点形状、可见行范围这些不涉及绘制的判断放进 `jkk-view` 的 `GraphModel`（10 个测试），app 只管画。这些判断在 TS 里散在 `GraphView.tsx` / `svgRenderer.tsx` / `CommitRow.tsx`，没有单测。
- **画法**：线和圆点画在列表上方的一层 `canvas` 里，按 `UniformListScrollHandle` 的偏移平移、只画可见条带；没有给每行各画一段。每行各画一段的话，跨很多行的长线要建「行 → 线段」索引，长线多时索引很大；一层 canvas 每帧只遍历一次线段（几千条），也不会在行边界断开。
- **圆点尺寸**：SVG 描边压在圆周上（内外各半），gpui 的 quad 边框画在边界以内，所以 quad 半径取「圆半径 + 半个线宽」，外轮廓才和 Tauri 版一样大。工作区伪行的虚线圆用 32 段折线加 `dash_array` 画（quad 的边框不支持虚线）。
- **偏离 Tauri 版**：
  - 工作区伪行只写「Local Changes」，不显示改动数：改动数要读工作区状态，留到 1c 接 diff 时一起做
  - 图那一列最多画 24 条车道，多出的被裁掉；Tauri 版是横向滚动。1b 先不做横向滚动
  - ref 标签不显示 PR 徽标（要走 GitHub API，迁移设计里属阶段 3）；悬停提示只给 gone 标记，完整 ref 名、远程名的提示后补
  - 没有选中、搜索、右键菜单、「加载更多 SVN 历史」
- **计划没写的坑**：
  - `PathPromptOptions` 是 gpui 自带的（Windows 上是系统目录对话框），不需要 rfd
  - jiff 1.x 的接口是 `Timestamp::to_zoned_datetime`，不是 0.2 的 `to_zoned`；`%-m` / `%-d` 去掉补零，对齐 `toLocaleString()` 在中文系统上的格式
  - gpui 的 `flex_shrink` 要传系数；`when` 在 `prelude::FluentBuilder` 里；Tooltip 在 `gpui_kit::component::tooltip`
  - 本仓库的 PreToolUse hook 拦一切 `git tag v…`，在临时 fixture 里建 tag 也一样。fixture 的 tag 改名 `rel-1`（名字对测试无影响）
- **为什么安全**：只读。打开仓库走 `graph::load`（libgit2 revwalk + refs + reflog），不调 git CLI、不写任何东西。截图用的 fixture 建在 scratchpad 的临时目录；本仓库只以只读方式打开过。

### Task 5 验证

- 截图（PrintWindow，2026-12-21）：fixture 仓库有分支、两次 `--no-ff` 合并、合并后删掉的分支、上游已删的分支（`gone`）、同提交的本地 / 远程分支（☁︎）、tag、工作区伪行，形状与配色逐项对照 `svgRenderer.tsx` / `styles.css`
- 滚动：往窗口发 25 次 `WM_MOUSEWHEEL` 后截图，圆点仍落在各自行的中线上，说明 canvas 读到的滚动偏移与列表同帧
- 没做帧率测量：后两次截图时屏幕已锁（LogonUI 在），锁屏下帧率测量作废；原型阶段已在解锁状态测过同一套渲染路径（5 万提交 p95 17 ms）

### 独立 review（2026-12-21，无阻断）

已改：

- 「仅本地」角标（`local_only`，spec §6.7）：最初漏了。它表示不交付，有安全含义；配色与悬停提示照 `.local-only-badge`
- 正文字号 13 → 12px（Tauri 版 `body { font-size: 12px }`）
- gone 标记沿用标签文字色，斜体、10px、0.75 透明度（`.ref-pill-gone`），不再写死红色；远程 ☁︎ 单独成块，左距 5px、0.75 透明度
- 图那一列至少两条车道宽（Tauri 版 `laneCount = max(1, 最大车道号) + 1`），单车道仓库的文字从 48px 起
- 标签上下 1px 内边距；远程标签字重 400

确认不改：

- 混合基线标注（`mixedBaselineLabel`）：TS 只在接合过 SVN 历史的图上标（`vcs === "git"` 由 `spliceHistory` 写入），普通 git 图同样不标。1b 不接合，行为一致；阶段 4 接 SVN 时一起移植
- 空仓库提示沿用 TS 原文「到左侧 Local Changes…」：1c 加上工作区面板后这句话就对了，届时再核对

记为差异、后补：标签按宽度收缩并在名字处省略（`min-width: 2em`）、日期 / hash / 作者的悬停提示、SVN 菱形的圆角接合、字体用 `system-ui` 的回退链（现在写死 Microsoft YaHei UI）。

### 第二次 review（2026-12-22，`/code-review high`，3 条，全部已改）

- **长虚线每帧整条切虚线**：HEAD 在几千行以下时，工作区伪行到 HEAD 的虚线有十几万像素长，gpui 先把整条切成虚线段再丢掉屏幕外的。改为 `jkk-view` 的 `visible_points`：先把折线裁到视口再交给绘制层，实线同样处理。裁剪起点退到整数个虚线周期（6px）处，虚线不会随滚动沿线爬动
- **右边界外的车道照样描边**：只做了纵向裁剪，24 条以外的车道每帧白画。`visible_points` 同时按右边界裁；第二父的线在上端就拐走，所以裁完再按剩下那一截判断一次。圆点同理跳过
- **窗口开不出来时留下隐形进程**：`detach_and_log_err` 写进 `log`，但没有装 logger；应用又只在窗口关闭时退出。改为 `fatal.rs`：弹系统消息框，然后以退出码 1 结束。消息框直接声明 `user32` 的 `MessageBoxW`，不加 crate（AGENTS.md §1.2 新增依赖要先确认）

验证（release 版，对照版用改动前的源码构建；屏幕已锁，只比 CPU 时间，不看帧率）：

- 临时 fixture：HEAD 在第 4281 个提交、300 条未合并的分支。同样滚 100 格，CPU 时间从约 1.0 s 降到 0.16–0.30 s
- 滚动后的截图与对照版比对：本仓库（只读打开）逐字节相同，fixture 只差 9 个字节（抗锯齿）
- 临时注入开窗错误：弹出「打不开窗口：…」，关掉后进程以退出码 1 结束。没有在真实的显卡驱动故障下试过
