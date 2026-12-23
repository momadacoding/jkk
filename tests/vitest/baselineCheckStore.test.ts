import { describe, expect, it } from 'vitest'
import type { Health } from '@/engine/svnInit'
import { createBaselineChecks } from '@/store/baselineCheckStore'
import { createFeedbackStore } from '@/store/feedbackStore'

const PATH = 'D:/work/a'
const OK: Health = { status: 'verified', rev: 7, unverified: [] }
const LYING: Health = { status: 'lying', files: ['Code/A.cs'] }

function setup() {
  const fb = createFeedbackStore({ now: () => 0, setTimeout: () => 0, clearTimeout: () => {} })
  return { fb, checks: createBaselineChecks(fb) }
}

/** 手动决定什么时候回来的核对。 */
function pending() {
  let resolve!: (h: Health) => void
  let reject!: (e: unknown) => void
  const promise = new Promise<Health>((res, rej) => { resolve = res; reject = rej })
  return { check: () => promise, resolve, reject }
}

describe('baselineChecks', () => {
  it('框开着做完：直接给结论，不另发提示', async () => {
    const { fb, checks } = setup()
    const p = pending()
    const run = checks.run(PATH, p.check)
    expect(checks.state(PATH)).toMatchObject({ phase: 'running', visible: true })
    p.resolve(OK)
    expect(await run).toEqual(OK)
    expect(checks.state(PATH)).toMatchObject({ phase: 'done', health: OK, visible: true })
    expect(fb.snapshot().toasts).toEqual([])
    expect(fb.snapshot().jobs).toEqual([])
    expect(fb.snapshot().done?.text).toBe('体检完成')
  })

  it('标签关掉又重开（状态不在组件里）：做完点「查看」仍打开结论', async () => {
    const { fb, checks } = setup()
    const p = pending()
    const run = checks.run(PATH, p.check)
    checks.hide(PATH) // 组件卸载时做的事
    p.resolve(LYING)
    await run
    const toast = fb.snapshot().toasts[0]
    expect(toast).toMatchObject({ tone: 'error', scope: PATH })
    toast.action!.run()
    // 重开的标签按路径读，写法不同也认得出
    expect(checks.state('d:\\work\\A')).toMatchObject({ phase: 'done', health: LYING, visible: true })
  })

  it('核对还在跑时再点：把框亮出来，不发第二次', async () => {
    const { checks } = setup()
    const p = pending()
    const run = checks.run(PATH, p.check)
    checks.hide(PATH)
    let again = 0
    expect(await checks.run(PATH, async () => { again++; return OK })).toBeNull()
    expect(again).toBe(0)
    expect(checks.state(PATH)?.visible).toBe(true)
    p.resolve(OK)
    await run
  })

  it('再体检一次：上一次留下的红色提示作废，不会点了打开别的东西', async () => {
    const { fb, checks } = setup()
    const p = pending()
    const run = checks.run(PATH, p.check)
    checks.hide(PATH)
    p.reject(new Error('断网'))
    expect(await run).toBeNull()
    expect(fb.snapshot().toasts).toHaveLength(1)
    expect(checks.state(PATH)).toMatchObject({ phase: 'failed', message: '断网', visible: false })
    await checks.run(PATH, async () => OK)
    expect(fb.snapshot().toasts).toEqual([])
    checks.close(PATH)
    expect(checks.state(PATH)).toBeNull()
  })

  it('两个仓库各管各的', async () => {
    const { checks } = setup()
    await checks.run(PATH, async () => OK)
    expect(checks.state('D:/work/b')).toBeNull()
  })
})
