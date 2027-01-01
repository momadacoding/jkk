import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { MAX_REFRESH_GAP_MS, createRefreshPacer } from '@/engine/refreshPacer'

// vitest 默认不接管 performance
beforeEach(() => { vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] }) })
afterEach(() => { vi.useRealTimers() })

const at = () => performance.now()

/** 每次耗时固定的扫描，记下每一轮的起止时刻。 */
function scan(ms: number) {
  const rounds: { start: number; end: number }[] = []
  const task = async () => {
    const round = { start: at(), end: Infinity }
    rounds.push(round)
    await new Promise((r) => setTimeout(r, ms))
    round.end = at()
  }
  return { rounds, task }
}

describe('createRefreshPacer', () => {
  it('空闲时来的请求立刻开跑', async () => {
    const pacer = createRefreshPacer()
    const { rounds, task } = scan(100)
    pacer.request('k', task)
    expect(rounds).toHaveLength(1)
  })

  it('上一轮花了多久，下一轮就至少隔多久', async () => {
    const pacer = createRefreshPacer()
    const { rounds, task } = scan(8000)
    pacer.request('k', task)
    await vi.advanceTimersByTimeAsync(3000)
    pacer.request('k', task)
    await vi.advanceTimersByTimeAsync(5000 + 7999)
    expect(rounds).toHaveLength(1)
    await vi.advanceTimersByTimeAsync(1)
    expect(rounds).toHaveLength(2)
    expect(rounds[1].start - rounds[0].end).toBe(8000)
  })

  it('间隔里才来的请求同样等到点；间隔过了再来的立刻开跑', async () => {
    const pacer = createRefreshPacer()
    const { rounds, task } = scan(1000)
    pacer.request('k', task)
    await vi.advanceTimersByTimeAsync(1500)
    pacer.request('k', task)
    expect(rounds).toHaveLength(1)
    await vi.advanceTimersByTimeAsync(500)
    expect(rounds).toHaveLength(2)
    await vi.advanceTimersByTimeAsync(5000)
    pacer.request('k', task)
    expect(rounds).toHaveLength(3)
  })

  // 现场：文件事件约 2 秒来一次，扫描一次 7–8 秒，原来一轮接一轮
  it('连续来事件：扫描时间不超过一半，最后一次事件之后一定还有一轮', async () => {
    const pacer = createRefreshPacer()
    const { rounds, task } = scan(7500)
    let last = 0
    const from = at()
    for (let i = 0; i < 60; i++) {
      last = at()
      pacer.request('k', task)
      await vi.advanceTimersByTimeAsync(2000)
    }
    const span = at() - from
    const busy = rounds.reduce((sum, r) => sum + Math.min(r.end, at()) - r.start, 0)
    // 第一轮前面没有间隔，所以容许多出一轮的一半
    expect(busy).toBeLessThanOrEqual(span / 2 + 7500 / 2)
    expect(rounds.length).toBeGreaterThan(5)
    await vi.advanceTimersByTimeAsync(20000)
    expect(rounds[rounds.length - 1].start).toBeGreaterThanOrEqual(last)
    const settled = rounds.length
    await vi.advanceTimersByTimeAsync(60000)
    expect(rounds).toHaveLength(settled)
  })

  it('补跑用最后一次传进来的任务', async () => {
    const pacer = createRefreshPacer()
    const seen: string[] = []
    const named = (name: string) => async () => {
      seen.push(name)
      await new Promise((r) => setTimeout(r, 100))
    }
    pacer.request('k', named('a'))
    pacer.request('k', named('b'))
    pacer.request('k', named('c'))
    await vi.advanceTimersByTimeAsync(1000)
    expect(seen).toEqual(['a', 'c'])
  })

  it('失败的一轮也算时间，之后照样补跑', async () => {
    const pacer = createRefreshPacer()
    let runs = 0
    const boom = async () => {
      runs++
      await new Promise((r) => setTimeout(r, 1000))
      throw new Error('boom')
    }
    pacer.request('k', boom)
    pacer.request('k', boom)
    await vi.advanceTimersByTimeAsync(1999)
    expect(runs).toBe(1)
    await vi.advanceTimersByTimeAsync(1)
    expect(runs).toBe(2)
  })

  it('同步抛错不会让这个 key 永远停在「在跑」', async () => {
    const pacer = createRefreshPacer()
    pacer.request('k', () => { throw new Error('boom') })
    await vi.advanceTimersByTimeAsync(0)
    const { rounds, task } = scan(10)
    pacer.request('k', task)
    await vi.advanceTimersByTimeAsync(0)
    expect(rounds).toHaveLength(1)
  })

  it('不同的 key 互不等待', () => {
    const pacer = createRefreshPacer()
    const a = scan(8000)
    const b = scan(10)
    pacer.request('a', a.task)
    pacer.request('b', b.task)
    expect(b.rounds).toHaveLength(1)
  })

  // 笔记本在扫描中途睡眠，「上一轮」会算成几小时，不能真等那么久
  it('间隔有上限', async () => {
    const pacer = createRefreshPacer()
    const { rounds, task } = scan(MAX_REFRESH_GAP_MS * 100)
    pacer.request('k', task)
    pacer.request('k', task)
    await vi.advanceTimersByTimeAsync(MAX_REFRESH_GAP_MS * 101)
    expect(rounds).toHaveLength(2)
  })

  it('release：等着的立刻开跑', async () => {
    const pacer = createRefreshPacer()
    const { rounds, task } = scan(8000)
    pacer.request('k', task)
    pacer.request('k', task)
    await vi.advanceTimersByTimeAsync(9000)
    expect(rounds).toHaveLength(1)
    pacer.release()
    expect(rounds).toHaveLength(2)
  })

  it('release 时正在跑：跑完马上接着跑后来的请求，只免这一次', async () => {
    const pacer = createRefreshPacer()
    const { rounds, task } = scan(8000)
    pacer.request('k', task)
    await vi.advanceTimersByTimeAsync(1000)
    pacer.release()
    pacer.request('k', task)
    await vi.advanceTimersByTimeAsync(7000)
    expect(rounds).toHaveLength(2)
    pacer.request('k', task)
    await vi.advanceTimersByTimeAsync(15999)
    expect(rounds).toHaveLength(2)
    await vi.advanceTimersByTimeAsync(1)
    expect(rounds).toHaveLength(3)
  })

  it('release 时在间隔里、还没有请求：下一次请求立刻开跑', async () => {
    const pacer = createRefreshPacer()
    const { rounds, task } = scan(8000)
    pacer.request('k', task)
    await vi.advanceTimersByTimeAsync(9000)
    pacer.release()
    pacer.request('k', task)
    expect(rounds).toHaveLength(2)
  })

  it('clear 之后等着的不再跑，在跑的结束后也不补跑', async () => {
    const pacer = createRefreshPacer()
    const { rounds, task } = scan(1000)
    pacer.request('k', task)
    pacer.request('k', task)
    pacer.clear()
    await vi.advanceTimersByTimeAsync(10000)
    expect(rounds).toHaveLength(1)
    // 还能接着用
    pacer.request('k', task)
    expect(rounds).toHaveLength(2)
  })
})
