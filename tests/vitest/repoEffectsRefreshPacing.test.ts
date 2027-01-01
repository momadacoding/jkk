// @vitest-environment jsdom
//
// 文件事件引起的状态扫描按上一轮的耗时隔开（`createRefreshPacer`）；用户自己点的操作不等。
import { act, renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ALL_CAPABILITIES } from '@/engine/capabilities'

const SCAN_MS = 8000
/** 每个 scope 读一次 diff 要多久；没列的立刻读完。 */
const diffMs: Record<string, number> = {}
let stagedNow: string[] | null = []
const calls: { cmd: string; at: number }[] = []

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (cmd: string, args?: { scope?: string, paths?: string[] }) => {
    calls.push({ cmd: args?.scope ? `${cmd} ${args.scope}` : cmd, at: performance.now() })
    if (cmd === 'read_diff') {
      return new Promise((r) => setTimeout(() => r({ files: [] }), diffMs[args?.scope ?? ''] ?? 0))
    }
    if (cmd === 'read_status') {
      return new Promise((r) => setTimeout(() => r({ staged: [], unstaged: [] }), SCAN_MS))
    }
    if (cmd === 'read_status_paths') {
      if (stagedNow === null) return Promise.reject(new Error('读不出来'))
      return Promise.resolve({ staged: stagedNow.map((path) => ({ path })), unstaged: [], ignoreCase: true })
    }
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

const { readStagedPaths, useRepoEffects, useRepoStore } = await import('@/store/repoStore')

const mount = (scope: string | null = null) => renderHook(({ path, scope }) => {
  const store = useRepoStore()
  const { releaseRefresh } = useRepoEffects(
    { ...store.state, path, capabilities: ALL_CAPABILITIES }, store, 'changes', scope, true,
  )
  return { ...store, releaseRefresh }
}, { initialProps: { path: 'C:/r', scope } })

const emit = (event: string, payload = 'C:/r') => act(async () => {
  for (const h of [...handlers]) if (h.event === event) h.handler({ payload })
})
const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms) })
const scans = (cmd = 'read_status') => calls.filter((c) => c.cmd === cmd).length

beforeEach(() => {
  calls.length = 0
  stagedNow = []
  for (const k of Object.keys(diffMs)) delete diffMs[k]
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

  // 冲突的 cherry-pick 之类：命令失败时不直接刷新，靠监听的事件
  it('用户点的 git 操作失败了：随后那次事件不等间隔', async () => {
    const { result } = mount()
    await emit('repo-changed')
    await wait(SCAN_MS + 1000)
    act(() => { result.current.releaseRefresh() })
    await emit('repo-changed')
    expect(scans()).toBe(2)
  })

  it('一个范围的 diff 读得慢，不拖累另一个范围', async () => {
    diffMs['unstaged:big'] = 20_000
    const view = mount('unstaged:big')
    await wait(20_000)
    await emit('repo-changed')
    await wait(20_000)
    view.rerender({ path: 'C:/r', scope: 'unstaged:small' })
    await wait(100)
    const before = scans('read_diff unstaged:small')
    await emit('repo-changed')
    expect(scans('read_diff unstaged:small')).toBe(before + 1)
  })

  it('等着的 diff 到点时已经切走：不再读旧的那个范围', async () => {
    diffMs['unstaged:big'] = 5000
    const view = mount('unstaged:big')
    await wait(5000)
    await emit('repo-changed')
    await wait(6000)
    await emit('repo-changed')
    const before = scans('read_diff unstaged:big')
    view.rerender({ path: 'C:/r', scope: 'unstaged:small' })
    await wait(60_000)
    expect(scans('read_diff unstaged:big')).toBe(before)
  })

  it('等着的 diff 因为点了目录被丢掉：再点回那个文件会重读', async () => {
    diffMs['unstaged:big'] = 5000
    const view = mount('unstaged:big')
    await wait(5000)
    await emit('repo-changed')
    await wait(6000)
    await emit('repo-changed')
    // 点目录时右侧没有要显示的文件
    view.rerender({ path: 'C:/r', scope: null })
    await wait(60_000)
    const before = scans('read_diff unstaged:big')
    view.rerender({ path: 'C:/r', scope: 'unstaged:big' })
    await wait(0)
    expect(scans('read_diff unstaged:big')).toBe(before + 1)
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
    view.rerender({ path: 'C:/other', scope: null })
    await wait(SCAN_MS * 3)
    expect(scans()).toBe(1)
  })
})

describe('readStagedPaths（提交前的核对用）', () => {
  it('现读，不用列表里可能还没刷新的那份', async () => {
    stagedNow = ['a.txt', 'b.txt']
    expect(await readStagedPaths('C:/r', ['a.txt'])).toEqual(['a.txt', 'b.txt'])
  })

  it('读不出来：退回列表里的那份', async () => {
    stagedNow = null
    expect(await readStagedPaths('C:/r', ['a.txt'])).toEqual(['a.txt'])
  })
})
