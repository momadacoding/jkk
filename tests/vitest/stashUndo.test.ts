import { describe, expect, it, vi } from 'vitest'
import { createFeedbackStore } from '@/store/feedbackStore'
import { restoreStash } from '@/store/stashUndo'

const fbStore = () => createFeedbackStore({ now: () => 0, setTimeout: () => 0, clearTimeout: () => {} })
const base = { path: 'D:/a', oid: 'a'.repeat(40), message: 'On main: x' }

describe('restoreStash', () => {
  it('放回成功：按原 oid 与说明调用，刷新，给提示', async () => {
    const fb = fbStore()
    const store = vi.fn(async () => {})
    const refresh = vi.fn(async () => {})
    await restoreStash({ ...base, fb, store, refresh })
    expect(store).toHaveBeenCalledWith({ path: base.path, oid: base.oid, message: base.message })
    expect(refresh).toHaveBeenCalledTimes(1)
    expect(fb.snapshot().toasts.map((t) => t.text)).toEqual(['已恢复，放回了 stash 列表最上面'])
  })

  it('放回失败：留一条不自动消失、不挑标签的提示，点「重试」能再放一次', async () => {
    const fb = fbStore()
    const store = vi.fn(async () => {}).mockRejectedValueOnce(new Error('同步还在进行'))
    await restoreStash({ ...base, fb, store, refresh: async () => {} })
    const [t] = fb.snapshot().toasts
    expect(t).toMatchObject({ tone: 'error', text: '没能恢复 stash：同步还在进行', sub: base.message })
    expect(t.action).toMatchObject({ label: '重试', standalone: true })
    fb.dismiss(t.id)
    t.action!.run()
    await vi.waitFor(() => expect(fb.snapshot().toasts.map((x) => x.text)).toEqual(['已恢复，放回了 stash 列表最上面']))
    expect(store).toHaveBeenCalledTimes(2)
  })

  it('放回了但刷新失败：不说成没恢复，免得重试放回两条', async () => {
    const fb = fbStore()
    await restoreStash({ ...base, fb, store: async () => {}, refresh: async () => { throw new Error('x') } })
    expect(fb.snapshot().toasts.map((t) => t.tone)).toEqual(['ok'])
  })
})
