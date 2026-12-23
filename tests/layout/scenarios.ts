/**
 * 布局测试的场景清单。与 `harness.tsx` 按 id 对应。
 *
 * 单独成文件、不依赖 React：`tests/vitest/dialogGuards.test.ts` 要读它，核对每个弹框组件都有
 * 场景。新增弹框而没加场景时 `pnpm test` 会失败，布局测试才不会悄悄漏掉它。
 */
export interface LayoutScenario {
  id: string
  /** 被测的弹框组件，与 `src/components/` 下的文件名一致。 */
  component: string
  /** 打开后点主按钮：错误要等 action 失败才出现。 */
  clickPrimary?: boolean
  /**
   * 打开后先点这个元素，再等 `thenShows` 这段文字出现才开始量：有的说明要用户操作之后才出现
   * （勾上「顺便删远程」→ 探测答「远程已经没有」）。
   */
  clickFirst?: { selector: string; thenShows: string }
  /**
   * 点了主按钮、错误出来之后，再等这段文字出现才开始量：有的内容是失败之后另查一趟才补上的
   * （删 worktree 撞上 worktree_busy → 查出占着它的进程列表）。
   */
  afterPrimaryShows?: string
}

export const SCENARIOS: LayoutScenario[] = [
  { id: 'confirm-long-warning', component: 'ConfirmDialog' },
  { id: 'confirm-long-message', component: 'ConfirmDialog' },
  { id: 'confirm-long-error', component: 'ConfirmDialog', clickPrimary: true },
  { id: 'confirm-discard-long', component: 'ConfirmDialog' },
  { id: 'prompt-long-message', component: 'PromptDialog' },
  { id: 'delete-branch-long-error', component: 'DeleteBranchDialog' },
  {
    id: 'delete-branch-remote-gone',
    component: 'DeleteBranchDialog',
    clickFirst: { selector: '.dlg-check input >> nth=0', thenShows: '远程上已经没有这条分支了' },
    clickPrimary: true,
  },
  { id: 'delete-worktree-long-error', component: 'DeleteWorktreeDialog', clickPrimary: true },
  // 撞上 worktree_busy：错误下面再挂一长串占用进程，每行带「结束进程」按钮
  {
    id: 'delete-worktree-busy-holders',
    component: 'DeleteWorktreeDialog',
    clickPrimary: true,
    afterPrimaryShows: '占着这个 worktree 的进程',
  },
  { id: 'deliver-long', component: 'DeliverDialog' },
  // 错误在内容末尾、只有一行：从顶部点交付，它最容易出在视野外或藏在按钮条下面
  { id: 'deliver-short-error', component: 'DeliverDialog', clickPrimary: true },
  // 按组提交：30 个组、200 个文件、超长路径与提交说明。预检是异步的：先点一下已选中的组（不触发任何事），
  // 等检查结果出来再量。点「提交到 SVN」后端拒绝：长错误要看得见
  {
    id: 'group-commit-long-error',
    component: 'GroupCommitDialog',
    clickFirst: { selector: '.gc-group.active', thenShows: '✓ 文本依赖：没有冲突' },
    clickPrimary: true,
  },
  // 有阻断：几百个文件分在几条原因下，「先跟进」在中间，主按钮置灰、按钮条上写原因
  {
    id: 'group-commit-blocked-long',
    component: 'GroupCommitDialog',
    clickFirst: { selector: '.gc-group.active', thenShows: '先处理「检查」里的问题' },
  },
  // PR2 的「检查」区：20 条语法问题、30 条警告、200 条提示（点开）、5 条没检查、超长路径与名字。
  // 后端在语法有错时不查名字，这里两样同时铺满只为量最坏的长度
  {
    id: 'group-commit-checks-long',
    component: 'GroupCommitDialog',
    clickFirst: { selector: '.gc-hints .gc-link', thenShows: '另有 200 处同名，多半无关' },
  },
  // 有警告时主按钮置灰；LuaJIT 设置行点开（超长路径、选择 / 保存 / 清除三个按钮）
  {
    id: 'group-commit-luajit-long',
    component: 'GroupCommitDialog',
    clickFirst: { selector: '.gc-luajit .gc-link', thenShows: '只在项目运行在 LuaJIT 上时设置' },
  },
  // 结果视图：拿不准有没有提交，SVN 原话很长，50 个没写回的文件各带「对比」
  { id: 'group-commit-result-long', component: 'GroupCommitDialog' },
  { id: 'follow-report-long', component: 'FollowReportDialog' },
  // 几十个冲突文件、长路径长原因，后面跟着泄漏与快照两段：三个按钮仍要够得着
  { id: 'follow-conflict-long', component: 'FollowConflictDialog' },
  // 点磁盘按钮之后后端失败：长错误挂在按钮条上方
  { id: 'follow-conflict-long-error', component: 'FollowConflictDialog', clickPrimary: true },
  // 几十个能解决的冲突（每行四个按钮）加一组要去 TortoiseSVN 的：按钮条仍要够得着
  { id: 'svn-conflicts-long', component: 'SvnConflictsDialog' },
  // 点了第一行的「用服务器的」：行内确认与提醒展开之后，确认按钮与按钮条都要够得着
  {
    id: 'svn-conflicts-confirm-long',
    component: 'SvnConflictsDialog',
    clickFirst: { selector: '.conflict-compare button >> nth=1', thenShows: '本地的改动丢掉' },
  },
  // 点「预览」：几百个本地改过 / 已 svn add 的文件，再挂一长串挡住追加的，「纳入」置灰，按钮条仍要够得着
  {
    id: 'svn-extensions-blocked-long',
    component: 'SvnExtensionsDialog',
    clickPrimary: true,
    afterPrimaryShows: '请先在 TortoiseSVN 里提交或还原它们',
  },
  // 先预览（主按钮此时是「预览」），再点「纳入」：后端失败的长错误要看得见
  {
    id: 'svn-extensions-append-error',
    component: 'SvnExtensionsDialog',
    clickFirst: { selector: 'button.primary', thenShows: '会纳入 1234 个文件' },
    clickPrimary: true,
  },
  { id: 'tsvn-hooks-long', component: 'TsvnHooksDialog' },
  // 报告里那个 Local-Only commit 改了 66 个文件；勾一个、点拆分，后端失败的长错误要看得见
  {
    id: 'split-local-only-long',
    component: 'SplitLocalOnlyDialog',
    clickFirst: { selector: '.dlg-check input >> nth=0', thenShows: '拆出 1 个文件' },
    clickPrimary: true,
  },
  // 已保存的快捷键注册失败的说明 + 保存失败的错误同时在框里
  { id: 'settings-long-error', component: 'SettingsDialog', clickPrimary: true },
  // 命令面板：几十个超长分支名、带长原因的置灰条目，列表自己滚、关闭按钮始终够得着
  { id: 'palette-long', component: 'CommandPalette' },
  { id: 'settings-load-failed', component: 'SettingsDialog' },
  // 「更新」停在服务器原版上的恢复框：上次失败的原话很长，点「继续」又失败（主按钮是「继续」）
  { id: 'sync-recovery-long', component: 'SyncRecoveryDialog', clickPrimary: true },
  // 停在冲突上：几十处冲突列在最上面，展开折叠着的长原文，再点「继续」又失败（设计 2026-12-05 §5.4）
  {
    id: 'sync-recovery-conflicts-long',
    component: 'SyncRecoveryDialog',
    clickFirst: { selector: '.recovery-details > summary', thenShows: '这次没有更新完' },
    clickPrimary: true,
    afterPrimaryShows: '处冲突没处理',
  },
  // 体检基线框（计划 2026-12-22-ui-feedback）：结论是「基线在撒谎」、清单几百条，「重建基线」要够得着
  { id: 'baseline-check-lying-long', component: 'BaselineCheckDialog' },
  // 没能核对：svn 的原话很长
  { id: 'baseline-check-failed-long', component: 'BaselineCheckDialog' },
]
