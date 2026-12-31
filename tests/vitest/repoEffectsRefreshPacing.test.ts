// @vitest-environment jsdom
//
// 文件事件引起的状态扫描按上一轮的耗时隔开（`createRefreshPacer`）；用户自己点的操作不等。
import { act, renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ALL_CAPABILITIES } from '@/engine/capabilities'

const SCAN_MS = 8000
const calls: { cmd: string; at: number }[] = []

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (cmd: string) => {
    calls.push({ cmd, at: performance.now() })
    if (cmd === 'read_status') {
      return new Promise((r) => setTimeout(() => r({ staged: [], unstaged: [] }), SCAN_MS))
    }
    if (cmd === 'read_status_paths') return Promise.resolve({ staged: [], unstaged: [], ignoreCase: true })
    return new Promise(() => {})
  },
}))

const handlers: { event: string; handler: (e: { payload: string }) => void }[] = []
vi.mock('@tauri-apps/api/event', () => ({
  listen: (event: string, handler: (e: { payload: string }) => void) => {
    const entry = { event, handler }
    handlers.push(entry)
    return Promise.resolve(() => { handlers.splice(handlers.indexOf(entry), 1) })
  },
}))

const { useRepoEffects, useRepoStore } = await import('@/store/repoStore')

const mount = () => renderHook(({ path }) => {
  const store = useRepoStore()
  useRepoEffects({ ...store.state, path, capabilities: ALL_CAPABILITIES }, store, 'changes', null, true)
  return store
}, { initialProps: { path: 'C:/r' } })

const emit = (event: string, payload = 'C:/r') => act(async () => {
  for (const h of [...handlers]) if (h.event === event) h.handler({ payload })
})
const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms) })
const scans = (cmd = 'read_status') => calls.filter((c) => c.cmd === cmd).length

beforeEach(() => {
  calls.length = 0
  handlers.length = 0
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] })
})
afterEach(() => { vi.useRealTimers() })

describe('文件事件引起的状态扫描', () => {
  it('扫描中又来事件：隔一轮的时间才补扫', async () => {
    mount()
    await emit('repo-changed')
    expect(scans()).toBe(1)
    await wait(2000)
    await emit('repo-changed')
    await wait(SCAN_MS - 2000 + SCAN_MS - 1)
    expect(scans()).toBe(1)
    await wait(1)
    expect(scans()).toBe(2)
  })

  it('便宜的读取不受影响，每次事件都读', async () => {
    mount()
    await emit('repo-changed')
    await wait(1000)
    await emit('repo-changed')
    expect(scans('load_graph')).toBe(2)
  })

  it('间隔里用户刷新：立刻全量扫', async () => {
    const { result } = mount()
    await emit('repo-changed')
    await wait(SCAN_MS + 1000)
    await emit('repo-changed')
    expect(scans()).toBe(1)
    act(() => { void result.current.refreshStatus('C:/r') })
    expect(scans()).toBe(2)
  })

  // 等着的那次全量要是先登记进状态读取的队列，这里就会变成 8 秒的全量读
  it('间隔里 Stage：照旧只重读那一个路径，不被等着的全量刷新拖慢', async () => {
    const { result } = mount()
    await emit('repo-changed')
    await wait(SCAN_MS + 1000)
    await emit('repo-changed')
    const none = () => ({ section: 'unstaged' as const, paths: [], anchor: null })
    await act(async () => { void result.current.refreshChanges('C:/r', none, ['a.txt']) })
    expect(scans('read_status_paths')).toBe(1)
    expect(scans()).toBe(1)
    // 等着的那次仍会补上
    await wait(SCAN_MS)
    expect(scans()).toBe(2)
  })

  it('用户点的同步做完（repo-settled）：补发的那次事件不等间隔', async () => {
    mount()
    await emit('repo-changed')
    await wait(SCAN_MS + 1000)
    await emit('repo-settled')
    await emit('repo-changed')
    expect(scans()).toBe(2)
  })

  it('别的仓库的 repo-settled 不算', async () => {
    mount()
    await emit('repo-changed')
    await wait(SCAN_MS + 1000)
    await emit('repo-settled', 'C:/other')
    await emit('repo-changed')
    expect(scans()).toBe(1)
  })

  it('换了仓库：旧仓库等着的刷新不再跑', async () => {
    const view = mount()
    await emit('repo-changed')
    await wait(SCAN_MS + 1000)
    await emit('repo-changed')
    view.rerender({ path: 'C:/other' })
    await wait(SCAN_MS * 3)
    expect(scans()).toBe(1)
  })
})
