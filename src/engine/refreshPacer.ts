/**
 * 文件事件引起的刷新：上一轮花了多久，下一轮至少隔多久再开始。
 *
 * 未提交改动很多时一次 `read_status` 要 7–8 秒，而文件事件约 2 秒来一次。只靠单飞
 * （`createSingleFlight`）的话，扫描期间来的事件会让它一结束马上再扫，几乎不停。这里把扫描
 * 时间压到一半以内：扫得快的仓库间隔也短，感觉不到差别。
 *
 * - 空闲时来的请求立刻开跑，不推迟
 * - 在跑、或者间隔没到时来的只记下来，到点跑一轮，所以最后一次改动之后一定会补刷一次
 *
 * **用户自己点的操作不经过这里**，直接调刷新函数；靠后端补发 `repo-changed` 刷新的那几个（更新、交付、
 * 跟进）由 `release` 免掉这一次的间隔。也不能做进单飞里：等着的全量刷新要是先登记进
 * `statusWanted`，用户这时 Stage 一个文件，本来只重读那一个路径，就会被并成 7 秒的全量读。
 */

/**
 * 间隔的上限。扫描中途电脑睡眠的话，「上一轮花了多久」会算成几小时。
 * 单次扫描比它还长时，扫描时间会超过一半。
 */
export const MAX_REFRESH_GAP_MS = 60_000

export interface RefreshPacer {
  /** 请求跑一轮。`task` 的成败由它自己处理，这里只看它什么时候结束。 */
  request(key: string, task: () => Promise<unknown>): void
  /** 用户点的操作刚做完：等着的、和在跑的那轮之后的下一轮，都不再等间隔。 */
  release(): void
  /** 等着的全部丢掉（换仓库、关标签）。在跑的照常跑完。之后可以接着用。 */
  clear(): void
}

export function createRefreshPacer(): RefreshPacer {
  interface Slot {
    running: boolean
    /** 早于这个时刻不开下一轮 */
    readyAt: number
    /** 在跑的这一轮结束后不留间隔（`release`） */
    skipGap?: boolean
    waiting?: () => Promise<unknown>
    timer?: ReturnType<typeof setTimeout>
  }
  let slots = new Map<string, Slot>()

  const start = (slot: Slot, task: () => Promise<unknown>) => {
    slot.running = true
    const from = performance.now()
    const settle = () => {
      const now = performance.now()
      slot.running = false
      slot.readyAt = slot.skipGap ? 0 : now + Math.min(now - from, MAX_REFRESH_GAP_MS)
      slot.skipGap = false
      schedule(slot)
    }
    // 包一层 async：同步抛错也要走到收尾，否则永远停在「在跑」
    void (async () => task())().then(settle, settle)
  }

  /** 有等着的、又没在跑也没定好时间，就定下一轮。 */
  const schedule = (slot: Slot) => {
    if (!slot.waiting || slot.running || slot.timer !== undefined) return
    const go = () => {
      slot.timer = undefined
      const task = slot.waiting
      slot.waiting = undefined
      if (task) start(slot, task)
    }
    const wait = slot.readyAt - performance.now()
    if (wait <= 0) go()
    else slot.timer = setTimeout(go, wait)
  }

  return {
    request(key, task) {
      let slot = slots.get(key)
      if (!slot) {
        slot = { running: false, readyAt: 0 }
        slots.set(key, slot)
      }
      // 用最后一次传进来的任务：同一个 key 做的是同一件事，最后那个闭包最新
      slot.waiting = task
      schedule(slot)
    },
    release() {
      for (const slot of slots.values()) {
        slot.skipGap = slot.running
        slot.readyAt = 0
        clearTimeout(slot.timer)
        slot.timer = undefined
        schedule(slot)
      }
    },
    clear() {
      for (const slot of slots.values()) {
        clearTimeout(slot.timer)
        slot.timer = undefined
        slot.waiting = undefined
      }
      slots = new Map()
    },
  }
}
