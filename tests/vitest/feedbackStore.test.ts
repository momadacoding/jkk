import { describe, expect, it } from 'vitest'
import { DONE_FLASH_MS, MAX_TOASTS, clip, createFeedbackStore, elapsedText, inScope, scopedFeedback, type Clock } from '@/store/feedbackStore'

/** 手动推进的假时钟。 */
function fakeClock() {
  let now = 1_000_000
  let seq = 0
  const timers = new Map<number, { at: number; fn: () => void }>()
  const clock: Clock = {
    now: () => now,
    setTimeout: (fn, ms) => {
      const id = ++seq
      timers.set(id, { at: now + ms, fn })
      return id
    },
    clearTimeout: (h) => {
      timers.delete(h as number)
    },
  }
  const advance = (ms: number) => {
    now += ms
    for (const [id, t] of [...timers].sort((a, b) => a[1].at - b[1].at)) {
      if (t.at <= now && timers.has(id)) {
        timers.delete(id)
        t.fn()
      }
    }
  }
  return { clock, advance, pending: () => timers.size }
}

describe('feedbackStore', () => {
  it('start 立刻进「进行中」，end 移出并闪一下结局', () => {
    const { clock, advance } = fakeClock()
    const fb = createFeedbackStore(clock)
    const job = fb.start('体检基线', { detail: '和服务器核对' })
    expect(fb.snapshot().jobs.map((j) => j.label)).toEqual(['体检基线'])
    expect(fb.running('体检基线')?.id).toBe(job.id)

    fb.end(job, '体检完成')
    expect(fb.snapshot().jobs).toEqual([])
    expect(fb.snapshot().done?.text).toBe('体检完成')
    advance(DONE_FLASH_MS)
    expect(fb.snapshot().done).toBeNull()
  })

  it('没有结局的结束不打断上一件的勾，勾照样按时消失（独立 review 第 1 条）', () => {
    const { clock, advance } = fakeClock()
    const fb = createFeedbackStore(clock)
    fb.end(fb.start('切换到 A'), '已切换到 A')
    advance(500)
    fb.end(fb.start('读取钩子'))
    expect(fb.snapshot().done?.text).toBe('已切换到 A')
    advance(DONE_FLASH_MS - 500)
    expect(fb.snapshot().done).toBeNull()
  })

  it('scope 跟着走：start、track 的提示、结局的勾都记上仓库；inScope 按标签筛', async () => {
    const { clock } = fakeClock()
    const fb = createFeedbackStore(clock)
    const a = scopedFeedback(fb, 'D:/a')
    a.start('体检基线')
    expect(fb.snapshot().jobs[0].scope).toBe('D:/a')
    await a.track('x', async () => 1, { ok: '好了' })
    expect(fb.snapshot().toasts[0].scope).toBe('D:/a')
    expect(fb.snapshot().done).toEqual({ text: '好了', scope: 'D:/a' })
    expect(inScope({ scope: 'D:/a' }, 'D:/b')).toBe(false)
    expect(inScope({ scope: 'D:/a' }, 'D:/a')).toBe(true)
    expect(inScope({}, 'D:/b')).toBe(true)
  })

  it('end 重复调用无害，不会把别的事移出', () => {
    const { clock } = fakeClock()
    const fb = createFeedbackStore(clock)
    const a = fb.start('a')
    fb.start('b')
    fb.end(a)
    fb.end(a)
    expect(fb.snapshot().jobs.map((j) => j.label)).toEqual(['b'])
  })

  it('track 成功：给提示；ok 返回 null 时只结束、不报成功', async () => {
    const { clock } = fakeClock()
    const fb = createFeedbackStore(clock)
    await fb.track('切换到 x', async () => true, { ok: (ok) => (ok ? '已切换到 x' : null) })
    expect(fb.snapshot().toasts.map((t) => t.text)).toEqual(['已切换到 x'])
    expect(fb.snapshot().jobs).toEqual([])

    await fb.track('切换到 y', async () => false, { ok: (ok) => (ok ? '已切换到 y' : null) })
    expect(fb.snapshot().toasts.map((t) => t.text)).toEqual(['已切换到 x'])
    expect(fb.snapshot().jobs).toEqual([])
  })

  it('track 失败：结束、原样抛回、不报（错误由调用方原来的出口报）', async () => {
    const { clock } = fakeClock()
    const fb = createFeedbackStore(clock)
    const boom = new Error('boom')
    await expect(fb.track('x', async () => { throw boom }, { ok: '成功' })).rejects.toBe(boom)
    expect(fb.snapshot().jobs).toEqual([])
    expect(fb.snapshot().toasts).toEqual([])
    expect(fb.snapshot().done).toBeNull()
  })

  it('提示按时消失：普通 3.2 秒、带动作 6 秒、error 不消失', () => {
    const { clock, advance } = fakeClock()
    const fb = createFeedbackStore(clock)
    fb.toast({ tone: 'ok', text: 'plain' })
    fb.toast({ tone: 'ok', text: 'undo', action: { label: '撤销', run: () => {} } })
    fb.toast({ tone: 'error', text: 'err' })
    advance(3200)
    expect(fb.snapshot().toasts.map((t) => t.text)).toEqual(['undo', 'err'])
    advance(2800)
    expect(fb.snapshot().toasts.map((t) => t.text)).toEqual(['err'])
    advance(60_000)
    expect(fb.snapshot().toasts.map((t) => t.text)).toEqual(['err'])
  })

  it('最多挂 MAX_TOASTS 条，挤掉的那条的计时器也停掉', () => {
    const { clock, pending } = fakeClock()
    const fb = createFeedbackStore(clock)
    for (let i = 0; i < MAX_TOASTS + 2; i++) fb.toast({ tone: 'ok', text: `t${i}` })
    expect(fb.snapshot().toasts.map((t) => t.text)).toEqual(['t2', 't3', 't4', 't5'])
    expect(pending()).toBe(MAX_TOASTS)
  })

  it('挤的是普通提示：不自动消失的、还能「撤销」的留着', () => {
    const { clock } = fakeClock()
    const fb = createFeedbackStore(clock)
    const action = { label: '查看', run: () => {} }
    fb.toast({ tone: 'error', text: '基线与服务器不符', action, ttl: 0 })
    fb.toast({ tone: 'ok', text: '已删除', action: { label: '撤销', run: () => {} } })
    for (let i = 0; i < MAX_TOASTS; i++) fb.toast({ tone: 'ok', text: `复制${i}` })
    expect(fb.snapshot().toasts.map((t) => t.text)).toEqual(['基线与服务器不符', '已删除', '复制2', '复制3'])
  })

  it('留着的已经满了：新来的普通提示照样显示一次', () => {
    const { clock } = fakeClock()
    const fb = createFeedbackStore(clock)
    for (let i = 0; i < MAX_TOASTS; i++) fb.toast({ tone: 'error', text: `e${i}` })
    fb.toast({ tone: 'ok', text: 'a' })
    fb.toast({ tone: 'ok', text: 'b' })
    expect(fb.snapshot().toasts.map((t) => t.text)).toEqual(['e0', 'e1', 'e2', 'e3', 'b'])
  })

  it('dismiss 停掉计时器；对不存在的 id 无害', () => {
    const { clock, pending } = fakeClock()
    const fb = createFeedbackStore(clock)
    const id = fb.toast({ tone: 'ok', text: 'x' })
    fb.dismiss(id)
    fb.dismiss(id)
    expect(fb.snapshot().toasts).toEqual([])
    expect(pending()).toBe(0)
  })

  it('订阅者在每次变化时收到通知，退订后不再收到', () => {
    const { clock } = fakeClock()
    const fb = createFeedbackStore(clock)
    let n = 0
    const off = fb.subscribe(() => n++)
    fb.start('a')
    fb.toast({ tone: 'ok', text: 'x' })
    expect(n).toBe(2)
    off()
    fb.start('b')
    expect(n).toBe(2)
  })

  it('elapsedText / clip', () => {
    expect(elapsedText(0, 4_999)).toBe('4 秒')
    expect(elapsedText(5_000, 0)).toBe('0 秒')
    expect(clip('abc', 80)).toBe('abc')
    expect(clip('x'.repeat(100), 10)).toBe('xxxxxxxxx…')
  })
})
