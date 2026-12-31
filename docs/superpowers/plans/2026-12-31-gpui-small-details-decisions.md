# GPUI 版补五处小地方 — 实现日志

规则照搬 Tauri 版的 `autoFetch.ts`、`mergeDrivers.ts`、`paletteEntries.ts`、`FeedbackLayer.tsx`、`StashView.tsx`、`WorktreeView.tsx`。

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| 1 命令窗口里的「SVN 更新」和「按组提交」 | 待验收 | `view/src/shell/palette.rs`、`toolbar.rs` | 规则测试、窗口测试 |
| 2 merge driver 没配好的横幅 | 待验收 | `view/src/refs/merge_risk.rs`、`app/src/driver_bar.rs` | 规则测试、窗口测试、真窗口 |
| 3 没看过的标签页也自动 Fetch，标签悬停说明 | 待验收 | `app/src/unseen.rs`、`shell.rs`、`view/src/remote/auto_fetch.rs` | 同上 |
| 4 复制之后说一声 | 待验收 | `app/src/copied.rs` | 窗口测试、真窗口 |
| 5 worktree、stash 行尾的按钮 | 待验收 | `app/src/sidebar.rs` | 规则测试、真窗口 |

真窗口指云端的 Linux 窗口。

## 决定

- **没看过的标签页不读整个仓库**，只取回、再数当前分支落后几个。Tauri 版一启动就把所有标签都读一遍，这里特意不做。启动后一分钟才第一次问，和看过的标签一样。
- **横幅平时只占一行**，点「详情」才展开说明和示例，示例能复制。Tauri 版一直整段挂着，也不能收。
- **复制的提示浮在状态栏上面**，不占一行，1.8 秒后收起；多行内容只显示第一行。所有复制都走 `copied::copy`。例外是从 diff 里按 Ctrl+C，那是控件自己的复制。
- **行尾按钮从右键菜单里挑**，做不了的不摆出来；Tauri 版是摆出来但点不了。
- **鼠标在按钮上时收起整行的说明**：GPUI 会让外层的说明盖住按钮自己的。
- **命令窗口里多一条「按组提交」**：Tauri 版没有，工具栏上有的按钮这里都该搜得到。体检、钩子、扩展名等阶段 4 的 PR 5 搬过来再加。
- 没有外部合并工具时的提示原来叫人去正式版，设置里早就能配了，改掉。`svn.rs`、`follow.rs`、`group_commit.rs` 里叫人去正式版重建基线的几处留给阶段 4 的 PR 5。

## 独立 review

2026-12-31，没有必须修的。提的 4 处都改了：

- 双击 stash 行尾的删除，第二下会落到顶上来的下一条，连删两条：第二下不算。
- 在应用里暂存第一个要用 driver 的文件时，横幅不出现：暂存、提交完再查一次。
- 右键或滚轮之后，整行的说明可能一直不出来：这两处都复位。
- 前面的标签页 Fetch 很慢时，后面的一直没有落后数：头一次先都看一眼，再逐个 Fetch。

没测到的：鼠标真的点行尾按钮、收起整行说明，只在真窗口里看过。
