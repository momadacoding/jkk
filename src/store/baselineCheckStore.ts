/**
 * 手动体检基线的状态，按仓库路径存在组件外面（计划 2026-12-22-ui-feedback Task 1）。
 *
 * 原来放在 `RepoTab` 的 state 里：核对放到后台、标签关掉又重开之后，做完的提示点「查看」改的是
 * 已经卸载的那个组件，框打不开，「基线与服务器不符」的清单和重建入口就此丢了（PR 266 独立
 * review 第 3 条）。现在重开的标签按路径读到同一份。
 */
import { describeHealth, healthDoneText, type Health } from '../engine/svnInit'
import { toErrorMessage } from '../engine/errors'
import { samePath } from '../engine/path'
import { feedback, type FeedbackStore, type ToastInput } from './feedbackStore'

/**
 * 体检基线框的三段：核对中、有结论、没能核对。`visible` 为假是「放到后台」：还在跑，框收起，
 * 工具栏胶囊里看得到；做完由右下角提示的「查看」再打开。
 */
export type BaselineCheckState =
  | { phase: 'running'; started: number; visible: boolean }
  | { phase: 'done'; health: Health; visible: boolean }
  | { phase: 'failed'; message: string; visible: boolean }

type Outcome = { phase: 'done'; health: Health } | { phase: 'failed'; message: string }

interface Entry {
  path: string
  state: BaselineCheckState | null
  /** 这次结论的提示；开始新的一次、关掉框时作废，不留一条点了打开别的东西的旧提示。 */
  toast?: number
}

export function createBaselineChecks(fb: FeedbackStore) {
  const entries: Entry[] = []
  const listeners = new Set<() => void>()

  // 同一个仓库的路径可能大小写、斜杠写法不同（Windows），与 App 找标签用同一个比较
  const find = (path: string) => entries.find((e) => samePath(e.path, path))
  const set = (entry: Entry, state: BaselineCheckState | null) => {
    entry.state = state
    listeners.forEach((l) => l())
  }
  const dropToast = (entry: Entry) => {
    if (entry.toast !== undefined) fb.dismiss(entry.toast)
    entry.toast = undefined
  }
  const setVisible = (path: string, visible: boolean) => {
    const entry = find(path)
    if (entry?.state && entry.state.visible !== visible) set(entry, { ...entry.state, visible })
  }

  /** 框开着就直接换成结论；放到后台的框不自己弹出来（可能在别的标签里），给一条提示。 */
  const finish = (entry: Entry, outcome: Outcome) => {
    const visible = entry.state?.visible ?? false
    set(entry, { ...outcome, visible })
    if (visible) return
    const notice = outcome.phase === 'done' ? describeHealth(outcome.health) : null
    const ok = notice?.tone === 'ok'
    const input: ToastInput = {
      tone: ok ? 'ok' : 'error',
      text: notice?.title ?? '没能完成体检基线',
      action: { label: '查看', run: () => setVisible(entry.path, true) },
      scope: entry.path,
      // 有问题的不自动消失
      ttl: ok ? 8000 : 0,
    }
    entry.toast = fb.toast(input)
  }

  return {
    state: (path: string): BaselineCheckState | null => find(path)?.state ?? null,

    /** 放到后台；标签卸载时也走这里，做完才会给提示。 */
    hide: (path: string) => setVisible(path, false),

    close(path: string) {
      const entry = find(path)
      if (!entry) return
      dropToast(entry)
      set(entry, null)
    },

    /** 核对一次。返回结论；没核对成、或已经有一次在跑（只把框亮出来）时返回 null。自己不抛。 */
    async run(path: string, check: () => Promise<Health>): Promise<Health | null> {
      let entry = find(path)
      if (entry?.state?.phase === 'running') {
        setVisible(path, true)
        return null
      }
      if (!entry) {
        entry = { path, state: null }
        entries.push(entry)
      }
      dropToast(entry)
      // 框先开、再联网：原来要等核对完才弹框，这几秒到几十秒里界面毫无变化
      set(entry, { phase: 'running', started: Date.now(), visible: true })
      const job = fb.start('体检基线', { detail: '拿基线和 SVN 服务器逐个文件核对', scope: path })
      let health: Health
      try {
        health = await check()
      } catch (err) {
        fb.end(job)
        finish(entry, { phase: 'failed', message: toErrorMessage(err) })
        return null
      }
      fb.end(job, healthDoneText(health))
      finish(entry, { phase: 'done', health })
      return health
    },

    subscribe(listener: () => void) {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
  }
}

/** 应用里只有这一份。 */
export const baselineChecks = createBaselineChecks(feedback)
