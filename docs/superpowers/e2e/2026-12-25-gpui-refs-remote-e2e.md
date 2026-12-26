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

## 分支与 tag 的写操作（PR 3）

2026-12-26 由 Claude 在真窗口里跑，方法同上。

- [x] BRANCHES 标题右边的 `+`：名字为空时 Enter 不提交；填好按 Enter 建出分支，不切换
- [x] 改名：原名预填并整段选中，直接打字就替换
- [x] 删除有未合并提交的分支：红字说明有几个提交、不在哪条分支上；按 Enter 什么都不发生
- [x] 勾上「同时删除远程分支」再删：本地、远程、远程跟踪分支都没了
- [x] 删除被 worktree 检出着的分支：worktree 默认勾上；里面有改动时拦下并说明，文件和分支都没动
- [x] 接着点「仍要删除」：worktree 和分支都删掉
- [x] 远程上已经没有这条分支：勾上后自动取消并说明
- [x] 右键远程分支 → Delete remote branch…
- [x] Push Tag：推到远程，提示「已推送」
- [x] 分支旁显示 PR 编号（已合并、合并后又落后两种），只读打开有 PR 的仓库看的

## 提交行右键菜单（PR 3）

- [x] 八项都在；HEAD 那条的 Checkout 灰掉
- [x] New Tag Here：建在点的那条提交上
- [x] Cherry Pick 有冲突：提示仓库停在半路、该怎么收尾，改动数更新
- [x] Checkout 某条提交、Revert
- [ ] Save as Patch：存盘框默认名是 `<短提交号>.patch`
- [ ] Copy Commit Hash、Copy Commit Info（跑的时候屏幕锁着，系统剪贴板不能用）
- [ ] 真中文输入法下，组字时按 Enter 只选字，不提交

## 工具栏（PR 4）

2026-12-26 由 Claude 在真窗口里跑，方法同上，远程是本地 bare 仓库。

- [x] Fetch：Pull 旁出现 `↓1`，本地分支不动
- [x] Pull：快进到上游，图跟过去
- [x] 两边各有新提交、`pull.ff=only`：不动仓库，提示可以 Ctrl+点击 Pull；Ctrl+点击后用 rebase 接上
- [x] 推送途中（`pre-push` hook 里 `sleep 15`）：四个按钮变灰，右侧出现「停止」；点了之后远程没有变
- [x] Ctrl+点击 Push：框里写明目标和会丢几个提交；按 Enter 只关框，远程没有变
- [x] 远程有没合进来过的提交时点 Force push：被拒绝，远程没有变
- [x] 推送途中换到别的 worktree 再换回来：「停止」还在，点了能停
- [x] 配了 `remote.pushDefault` 指向别的远程时 Ctrl+点击 Push：拒绝并说明会推到哪
- [ ] 改写自己的提交后 Force push 成功（真窗口里没试，有自动用例）
- [x] 开着不动，到时间自己 Fetch
- [x] SVN 混合仓库只有 Stash 一个按钮（用假的 `.svn` 目录加配置文件）
- [ ] 要输密码的远程、断网

## stash（PR 4）

- [x] Stash：连新增文件一起收起，STASHES 里多一条；没有改动时说明没东西可收
- [ ] Ctrl+点击 Stash：新增文件留在磁盘上（真窗口里没试，有自动用例）
- [x] 右键 stash：Apply、Pop、Drop
- [x] Drop：不问就删，提示条上能「撤销」，点了之后原样回来
- [x] Drop 之后再 Fetch：Fetch 的提示不会盖掉「撤销」
- [x] Pop 撞上冲突：说明有冲突、stash 还留着
- [x] 切分支途中新建分支：提示上一次没做完；等它做完点「再试一次」，名字不用重填
