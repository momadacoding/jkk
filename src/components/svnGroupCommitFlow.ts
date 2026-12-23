/**
 * 「按组提交…」与横幅上「恢复」的流程（计划 2026-12-17-svn-group-commit-pr1 Task 6）。
 *
 * 与 `svnSyncOutFlow.ts` 同一结构：不依赖 React，依赖全部从参数进来，能在 node 环境里测先后顺序。
 * 框本身（选组、预检、确认）在 `GroupCommitDialog`，这里只管：打开前的 merge driver 确认、提交时占住
 * `running`、提交成了接着跟进、横幅「恢复」之后把结局交给框。
 */
import {
  svnGroupCommit,
  svnGroupCommitCandidates,
  svnGroupCommitContinue,
  svnGroupCommitPreview,
  svnSetLuajit,
} from '../store/repoStore'
import { needsRetry, type GroupCommitOutcome } from '../engine/svnGroupCommit'
import type { GroupCommitRequest } from './GroupCommitDialog'
import { createAfterSync, exclusive, runOnBanner, type SyncActionBusy } from './svnFlowShared'

export interface GroupCommitFlowDeps {
  repoPath: string
  /** 与更新、交付共用：提交的那一下与另一次同步不能同时走。 */
  running: { current: boolean }
  /** 预检算 T 走 merge-tree，会调用 merge driver；返回 false 时不打开。 */
  guardMerge: () => Promise<boolean>
  clearError: () => void
  reportError: (err: unknown) => void
  refreshSvnSyncState: (path: string) => Promise<void>
  refreshSvnSync: (path: string) => Promise<void>
  fetchSvnLog: (path: string) => Promise<unknown>
  setSyncActionBusy: (busy: SyncActionBusy | null) => void
  /** 现成的「跟进」（`svnSyncFlow` 的 `handleFollow`）：冲突框、报告框都在那条流程里。 */
  follow: () => Promise<void>
  /** 没写回的文件的「对比」，见 `GroupCommitRequest.compare`。 */
  compare: GroupCommitRequest['compare']
  /** 「设置 LuaJIT…」里的「选择…」：系统的选文件框，取消返回 null。 */
  pickFile: GroupCommitRequest['pickLuajit']
  /** 显示按组提交框（`null` 不会传进来：关框由框自己调 onClose）。 */
  show: (request: GroupCommitRequest) => void
}

/** 提交时撞上别的同步在走。后端的锁也拦，这里让它不必走到后端才失败。 */
export const GROUP_COMMIT_BUSY = '有一次更新、交付或跟进正在进行，等它结束再提交。'

export function createGroupCommitFlow(d: GroupCommitFlowDeps) {
  const afterSync = createAfterSync(d)

  const request = (initialGroup?: string, outcome?: GroupCommitOutcome): GroupCommitRequest => ({
    initialGroup,
    outcome,
    loadCandidates: () => svnGroupCommitCandidates(d.repoPath),
    preview: (commits) => svnGroupCommitPreview(d.repoPath, commits),
    /**
     * 框开着的时候不占 `running`：框可能开很久，占着的话更新、交付、自动跟进全被挡住。只在提交的这一下占。
     * 成败都刷新同步状态：失败也可能留下了记录（结果拿不准时 journal 留着），横幅要立刻跟上。
     */
    commit: async (expect) => {
      if (d.running.current) throw new Error(GROUP_COMMIT_BUSY)
      d.running.current = true
      let outcome: GroupCommitOutcome
      try {
        outcome = await svnGroupCommit(d.repoPath, expect)
      } finally {
        d.running.current = false
        await afterSync()
      }
      // 提交成了：分支上这一组的提交要换成 SVN 上的这次提交。放开 `running` 之后再跟进（跟进自己要占它），
      // 不等：结果视图先出来，跟进的冲突框、报告框随后盖在上面。有没写回的文件时 journal 还在，
      // 跟进会被它挡回来：等用户在横幅上「恢复」写完再跟进
      if (outcome.kind === 'committed' && !needsRetry(outcome)) void d.follow()
      return outcome
    },
    follow: d.follow,
    compare: d.compare,
    setLuajit: (luajit) => svnSetLuajit(d.repoPath, luajit),
    pickLuajit: d.pickFile,
  })

  /** 工具栏「按组提交…」与提交图右键「按组提交「组名」…」。 */
  const open = async (group?: string) => {
    d.clearError()
    if (!(await d.guardMerge())) return
    d.show(request(group))
  }

  /** 横幅上的「恢复」：结局显示在按组提交框的结果视图里；提交成了接着跟进（放开 `running` 之后）。 */
  const resume = async () => {
    const box: { outcome: GroupCommitOutcome | null } = { outcome: null }
    await exclusive(d.running, async () => {
      d.clearError()
      box.outcome = await runOnBanner(
        d,
        afterSync,
        { id: 'groupCommitContinue', label: '正在恢复…' },
        () => svnGroupCommitContinue(d.repoPath),
      )
    })
    if (!box.outcome) return
    d.show(request(undefined, box.outcome))
    if (box.outcome.kind === 'committed' && !needsRetry(box.outcome)) await d.follow()
  }

  return { openGroupCommit: open, handleGroupCommitContinue: resume }
}
