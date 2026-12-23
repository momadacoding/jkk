/**
 * 统一的操作反馈（计划 2026-12-22-ui-feedback）：「进行中」和「结局提示」的状态。
 *
 * 用户反馈「有些按钮点了没反馈」：体检基线要连 SVN 服务器核对几秒到几十秒，这期间界面什么都
 * 不显示；右键 Checkout 确认后框一关，几秒内看不出在干活；复制、切分支、删 stash 做完也不说。
 * 三条规则：
 * 1. 点下去马上有变化（由各个入口自己做：框先开、按钮转圈）。
 * 2. 超过约 1 秒的事进「进行中」：`start` / `end`，或用 `track` 包一层。工具栏胶囊显示它。
 * 3. 做完给结局：成功走 `toast`（几秒后自己消失，可带一个动作）。失败**不在这里报**：调用方原来的
 *    出口（顶部红条、框内错误）照旧，免得同一个错误报两遍。
 *
 * 纯逻辑，不依赖 React：时钟可注入，测试里用假时钟。组件经 `useSyncExternalStore` 订阅。
 */
import { samePath } from '../engine/path'

export interface Job {
  id: number
  /** 胶囊上的字，短：「体检基线」「切换到 feature/x」。 */
  label: string
  /** 展开列表里的第二行说明。 */
  detail?: string
  /** 开始时间（毫秒），胶囊据此显示「已用 N 秒」。 */
  started: number
  /**
   * 属于哪个仓库标签（仓库路径）。所有标签都挂着、只是藏起来，状态是全应用一份：
   * 胶囊只显示自己标签的事，提示里点「查看」要先切到它所属的标签（独立 review 第 2 条）。
   */
  scope?: string
}

export type ToastTone = 'ok' | 'info' | 'error'

export interface ToastAction {
  label: string
  /** 不依赖所属标签还开着（「撤销」只要仓库路径）：点了直接执行，不切标签。 */
  standalone?: boolean
  run: () => void
}

export interface Toast {
  id: number
  tone: ToastTone
  text: string
  /** 第二行，等宽小字：提交号、路径、stash 说明。 */
  sub?: string
  action?: ToastAction
  /** 同 `Job.scope`；不属于哪个仓库（比如复制）时缺省。 */
  scope?: string
}

export type ToastInput = Omit<Toast, 'id'> & {
  /** 多久后自己消失，毫秒；0 表示不自动消失。缺省：有动作 6 秒，否则 3.2 秒，`error` 不消失。 */
  ttl?: number
}

export interface FeedbackSnapshot {
  jobs: readonly Job[]
  toasts: readonly Toast[]
  /** 最近一件做完的事，胶囊上闪一下勾；`DONE_FLASH_MS` 后清掉。 */
  done: { text: string; scope?: string } | null
}

export interface Clock {
  now: () => number
  setTimeout: (fn: () => void, ms: number) => unknown
  clearTimeout: (handle: unknown) => void
}

/**
 * 同时最多挂几条提示：再多就把最旧的**普通**提示挤掉，屏幕右下角不该堆成一列。报错的、带动作的
 * 不挤：连着复制几次就把「基线与服务器不符」或「撤销」挤没了（PR 266 独立 review 第 5 条）。
 */
export const MAX_TOASTS = 4
export const DONE_FLASH_MS = 1500
const TTL_PLAIN = 3200
const TTL_WITH_ACTION = 6000

export type TrackOk<T> = string | ToastInput | ((value: T) => ToastInput | string | null)

export interface JobOptions {
  detail?: string
  scope?: string
}

export interface FeedbackStore {
  start(label: string, opts?: JobOptions): Job
  /** 结束一件事；`doneText` 给了就在胶囊上闪一下。重复调用无害。 */
  end(job: Job, doneText?: string): void
  /**
   * 包一层：开始即进「进行中」，结束时给结局。`ok` 返回 `null` 表示这次不报成功（比如命令
   * 其实失败了、已经由调用方报过）。抛出的异常原样抛回，不在这里报。
   */
  track<T>(label: string, run: () => Promise<T>, opts?: JobOptions & { ok?: TrackOk<T> }): Promise<T>
  toast(input: ToastInput): number
  dismiss(id: number): void
  /** 同名的事正在进行就返回它：入口据此不发第二次。 */
  running(label: string): Job | undefined
  subscribe(listener: () => void): () => void
  snapshot(): FeedbackSnapshot
}

export function createFeedbackStore(clock: Clock): FeedbackStore {
  let seq = 0
  let snap: FeedbackSnapshot = { jobs: [], toasts: [], done: null }
  let doneTimer: unknown = null
  const timers = new Map<number, unknown>()
  const listeners = new Set<() => void>()

  const set = (next: Partial<FeedbackSnapshot>) => {
    snap = { ...snap, ...next }
    listeners.forEach((l) => l())
  }

  const store: FeedbackStore = {
    start(label, opts = {}) {
      const job: Job = { id: ++seq, label, detail: opts.detail, scope: opts.scope, started: clock.now() }
      set({ jobs: [...snap.jobs, job] })
      return job
    },

    end(job, doneText) {
      const still = snap.jobs.some((j) => j.id === job.id)
      if (!still && !doneText) return
      // 只有换上新的结局才停旧的计时器：没有结局的结束（失败、只读状态）不该让上一件的勾一直挂着
      //（独立 review 第 1 条）
      if (doneText) {
        if (doneTimer !== null) clock.clearTimeout(doneTimer)
        doneTimer = clock.setTimeout(() => {
          doneTimer = null
          set({ done: null })
        }, DONE_FLASH_MS)
      }
      set({
        jobs: snap.jobs.filter((j) => j.id !== job.id),
        done: doneText ? { text: doneText, scope: job.scope } : snap.done,
      })
    },

    async track(label, run, opts = {}) {
      const job = store.start(label, { detail: opts.detail, scope: opts.scope })
      let value
      try {
        value = await run()
      } catch (err) {
        store.end(job)
        throw err
      }
      const ok = typeof opts.ok === 'function' ? opts.ok(value) : opts.ok
      const input: ToastInput | null = typeof ok === 'string' ? { tone: 'ok', text: ok } : (ok ?? null)
      store.end(job, input ? input.text : undefined)
      if (input) store.toast({ scope: opts.scope, ...input })
      return value
    },

    toast({ ttl, ...rest }) {
      const id = ++seq
      const old = [...snap.toasts]
      const evicted: Toast[] = []
      while (old.length + 1 > MAX_TOASTS) {
        const i = old.findIndex((t) => t.tone !== 'error' && !t.action)
        if (i < 0) break
        evicted.push(...old.splice(i, 1))
      }
      // 挤掉的那条也要停它的计时器，免得过会儿去删一条已经不在的
      for (const gone of evicted) {
        const t = timers.get(gone.id)
        if (t !== undefined) clock.clearTimeout(t)
        timers.delete(gone.id)
      }
      set({ toasts: [...old, { ...rest, id }] })
      const life = ttl ?? (rest.tone === 'error' ? 0 : rest.action ? TTL_WITH_ACTION : TTL_PLAIN)
      if (life > 0) timers.set(id, clock.setTimeout(() => store.dismiss(id), life))
      return id
    },

    dismiss(id) {
      const t = timers.get(id)
      if (t !== undefined) clock.clearTimeout(t)
      timers.delete(id)
      if (!snap.toasts.some((x) => x.id === id)) return
      set({ toasts: snap.toasts.filter((x) => x.id !== id) })
    },

    running(label) {
      return snap.jobs.find((j) => j.label === label)
    },

    subscribe(listener) {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },

    snapshot() {
      return snap
    },
  }
  return store
}

/** 某个仓库标签用的一份：开始的事、给的提示都记上这个仓库。 */
export function scopedFeedback(store: FeedbackStore, scope: string) {
  return {
    start: (label: string, detail?: string) => store.start(label, { detail, scope }),
    end: store.end,
    track: <T,>(label: string, run: () => Promise<T>, opts: { detail?: string; ok?: TrackOk<T> } = {}) =>
      store.track(label, run, { ...opts, scope }),
    toast: (input: ToastInput) => store.toast({ scope, ...input }),
    dismiss: store.dismiss,
    /** 本仓库同名的事是否在进行（标签重新挂载后组件状态丢了，靠这里认出来）。 */
    running: (label: string) => store.snapshot().jobs.find((j) => j.label === label && inScope(j, scope) && j.scope !== undefined),
  }
}

/** 胶囊只看自己标签的事；没有 scope 的（不属于哪个仓库）各标签都显示。 */
export function inScope(item: { scope?: string }, scope: string | undefined): boolean {
  // 同一个仓库的路径可能大小写、斜杠写法不同（Windows），与 App 找标签用同一个比较
  return item.scope === undefined || scope === undefined || samePath(item.scope, scope)
}

/** 应用里只有这一份：工具栏胶囊、右下角提示、各个入口都用它。 */
export const feedback = createFeedbackStore({
  now: () => Date.now(),
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (h) => globalThis.clearTimeout(h as ReturnType<typeof setTimeout>),
})

/** 「已用 N 秒」。 */
export function elapsedText(started: number, now: number): string {
  return `${Math.max(0, Math.floor((now - started) / 1000))} 秒`
}

/** 提示第二行太长时截断（提交信息、长路径）；完整内容在原处都看得到。 */
export function clip(text: string, max = 80): string {
  return text.length > max ? `${text.slice(0, max - 1)}…` : text
}
