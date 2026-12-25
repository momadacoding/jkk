# GPUI 迁移阶段 3：分支与远程 E2E 清单

> 计划：[2026-12-25-gpui-refs-remote.md](../plans/2026-12-25-gpui-refs-remote.md)。每个 PR 补上自己那部分。

全部在临时仓库里走，不拿真实仓库试。没跑的不勾。启动方式：在 `gpui/` 下 `cargo run -p jkk-gpui -- <仓库路径>`。

## 侧边栏（PR 2）

2026-12-25 由 Claude 在真窗口里跑，用窗口消息模拟鼠标，逐步截图并核对 `git status`。

- [x] 四个分区都列出来；Remote 和 TAGS 默认收起，有 stash 时 STASHES 默认展开
- [x] 当前分支和当前 worktree 有圆点；`↑1`、`gone` 标记正确
- [x] 305 个分支时拖滚动条到底，列表正常
- [x] 单击分支：图滚到它的提交并选中，详情跟着换；检出着它的 worktree 一起亮
- [x] 单击 stash：下方显示它的内容
- [x] 在别处改了仓库：不用动手，改动数自己更新
- [x] 单击提交不在图上的 worktree：右边出提示，侧边栏不动；双击照样打开
- [x] 正在看的 stash 在别处被删：详情收起
- [x] 右键菜单不被悬停提示盖住
- [x] SVN 混合仓库：没有 Remote、TAGS、WORKTREES，`svn/base` 标「基线」，落后的分支标「落后基线」（用假的 `.svn` 目录加配置文件，不是真的 SVN 工作副本）

## 检出（PR 2）

- [x] 双击本地分支：切过去，圆点、图、worktree 的分支名都跟着变
- [x] 有会被覆盖的改动：拒绝，说出是哪个文件，仓库不动
- [x] 分支被别的 worktree 占用：拒绝，说出在哪
- [x] 右键远程分支 → Checkout as local branch：建出跟踪它的本地分支
- [x] 双击 tag：进入游离 HEAD
- [x] 双击 worktree：当前窗口换到那个目录
- [x] 双击目录已经不在的 worktree：说明打不开，留在当前仓库
- [x] 检出途中（`post-checkout` hook 里 `sleep 6`）：再检出会说「上一次操作还没完成」，暂存按钮变灰；做完提示自己消失
- [x] 检出途中换到别的 worktree：检出照样做完，新界面不受影响
- [x] SVN 混合仓库里双击落后基线的分支：拒绝，提示去正式版（同上）
