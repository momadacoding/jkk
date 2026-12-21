/**
 * 「更新」（`svnSyncFlow`）与「交付」（`svnSyncOutFlow`）两条流程共用的小块。
 *
 * 原来两边逐行各抄一份（第 77 号 issue）：交付侧修好的问题，更新侧要等单独的 PR 再照抄一遍。
 * 只收两边**完全相同**的部分；各自不同的（更新侧的跟进刷新、交付侧失败时也刷新的 `refreshing`）
 * 留在各自的流程里。
 */
import type { OutcomeNotice, SyncActionId } from '../engine/svnSyncIn'
import type { SyncOutActionId } from '../engine/svnSyncOut'
import type { GroupCommitActionId } from '../engine/svnGroupCommit'
import type { ConfirmRequest } from './ConfirmDialog'

export interface AfterSyncDeps {
  repoPath: string
  reportError: (err: unknown) => void
  refreshSvnSyncState: (path: string) => Promise<void>
  refreshSvnSync: (path: string) => Promise<void>
  fetchSvnLog: (path: string) => Promise<unknown>
}

/**
 * 同步收尾之后的刷新。`repo-changed` 由后端补发，这里只补它不管的 SVN 侧状态。
 *
 * **自己不抛**：它跑在对话框的 `action` 里，同步已经落地之后再抛，对话框会留在原地报错、
 * 按钮还能点，用户以为没做成；失败之后抛的话，后端原文（交付 D6 失败时那是用户唯一知道
 * 「提交已经成功、点继续」的地方）会被顶掉（交付最终 review 第 3 条）。刷新失败只进错误条。
 *
 * 两项同时发、各报各的错。复查必须在命令返回的这一拍里进去，才能与后端补发的 `repo-changed`
 * 共用一轮 `svn status`（见 `SvnSyncFlowDeps.refreshSvnSync` 与 `repoStore` 的 `refreshSvnSync`）；
 * 排在读同步状态后面的话多半要白扫一遍，
 * 同步状态读不出来也不该让复查不跑。
 *
 * `checked` 为真时不复查：调用方已经把命令带回的判定写回了（跟进的 `SyncAfterFollow`）。
 */
export function createAfterSync(d: AfterSyncDeps): (checked?: boolean) => Promise<void> {
  return async (checked = false) => {
    const results = await Promise.allSettled([
      d.refreshSvnSyncState(d.repoPath),
      checked ? Promise.resolve() : d.refreshSvnSync(d.repoPath),
    ])
    for (const r of results) if (r.status === 'rejected') d.reportError(r.reason)
    void d.fetchSvnLog(d.repoPath)
  }
}

/**
 * 同一时间只走一个流程。预览要跑 `svn status -u`（网络），那几秒里界面上没有框挡着，
 * 工具栏的按钮和横幅上的按钮都点得到；两个流程的确认框会互相顶替
 * （PR #49 Codex review #5）。后端的锁拦得住第二次执行，拦不住界面的错乱。
 *
 * `running` 由调用方用 `useRef` 持有：更新与交付两个流程共用同一个，互相也挡。
 */
export async function exclusive(
  running: { current: boolean },
  run: () => Promise<void>,
): Promise<void> {
  if (running.current) return
  running.current = true
  try {
    await run()
  } finally {
    running.current = false
  }
}

/** 横幅上正在执行的那颗按钮：`id` 是按钮的 id，`label` 是执行中替换上去的文案。 */
export interface SyncActionBusy {
  id: SyncActionId | SyncOutActionId | GroupCommitActionId
  label: string
}

export interface OnBannerDeps {
  reportError: (err: unknown) => void
  /** 横幅上的进度。`null` 复位。 */
  setSyncActionBusy: (busy: SyncActionBusy | null) => void
}

/**
 * 不弹确认框、直接执行横幅上的按钮（2026-11-19 使用报告问题 2：rebase 冲突时的「我已解决，继续」）。
 *
 * 确认框原来还兼着两件事，这里接过来：
 *
 * - 执行中的进度：挪到按钮上（`setSyncActionBusy`），不然点完没有任何反馈；
 * - 出错时的去处：没有框可以留在原地显示错误，进错误条。先刷新再报：失败也可能推进了记录，
 *   用户看到错误时横幅要已经是新的样子（同交付的 `refreshing`）。
 *
 * 返回结局；出错返回 `null`（错误已经报过）。
 */
export async function runOnBanner<T>(
  d: OnBannerDeps,
  afterSync: () => Promise<void>,
  busy: SyncActionBusy,
  run: () => Promise<T>,
): Promise<T | null> {
  d.setSyncActionBusy(busy)
  try {
    const outcome = await run()
    await afterSync()
    return outcome
  } catch (err) {
    await afterSync()
    d.reportError(err)
    return null
  } finally {
    d.setSyncActionBusy(null)
  }
}

/** 结局提示。`null`（成功不打扰）时什么都不弹；`notice` 让它只有一个按钮。 */
export async function showOutcomeNotice(
  confirm: (request: ConfirmRequest) => Promise<boolean>,
  n: OutcomeNotice | null,
): Promise<void> {
  if (!n) return
  await confirm({ title: n.title, message: n.detail, confirmLabel: '知道了', notice: n.tone })
}
